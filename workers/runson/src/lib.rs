//! RunsOn OTLP/HTTP to authorized o11y Project sinks.
#![cfg(any(target_arch = "wasm32", test))]

#[cfg(target_arch = "wasm32")]
mod edge;

mod auth;

use flate2::read::MultiGzDecoder;
use serde::Deserialize;
use std::io::Read;

const LIMIT: usize = 1024 * 1024;
const PROTOBUF: &str = "application/x-protobuf";

#[derive(Clone, Copy, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Signal {
    Logs,
    Traces,
    Metrics,
}

impl Signal {
    fn parse(path: &str) -> Option<Self> {
        match path {
            "/v1/logs" => Some(Self::Logs),
            "/v1/traces" => Some(Self::Traces),
            "/v1/metrics" => Some(Self::Metrics),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Traces => "traces",
            Self::Metrics => "metrics",
        }
    }
}

/// Only the approved o11y settings supply these values. The sink tag and signal
/// select `o11y_<signal>_<tag>` on the Project's main branch.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    keys: Vec<auth::PublicKey>,
    project: String,
    sink: String,
    workload: String,
    signals: Vec<Signal>,
}

impl Route {
    fn valid(&self) -> bool {
        let valid_id = |s: &str| {
            (1..=128).contains(&s.len())
                && !matches!(s, "." | "..")
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        };
        valid_id(&self.project)
            && self.sink.len() == 4
            && self
                .sink
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && self.workload.starts_with("work_")
            && self.workload.len() > 5
            && valid_id(&self.workload)
            && !self.signals.is_empty()
    }

    fn binding(&self) -> String {
        format!("SPIRAL_OIDC_{}", self.workload)
    }

    fn endpoint(&self, signal: Signal) -> String {
        format!(
            "https://o11y.spiral.build/projects/{}/sinks/{}/workloads/{}/v1/{}",
            self.project,
            self.sink,
            self.workload,
            signal.name()
        )
    }
}

#[derive(Debug, PartialEq)]
enum Encoding {
    Identity,
    Gzip,
}

fn encoding(media: &str, coding: Option<&str>) -> Option<Encoding> {
    if !media.eq_ignore_ascii_case(PROTOBUF) {
        return None;
    }
    match coding {
        None => Some(Encoding::Identity),
        Some(s) if s.eq_ignore_ascii_case("identity") => Some(Encoding::Identity),
        Some(s) if s.eq_ignore_ascii_case("gzip") => Some(Encoding::Gzip),
        _ => None,
    }
}

#[derive(Debug, PartialEq)]
enum BodyError {
    Invalid,
    TooLarge,
}

fn decode(bytes: Vec<u8>, encoding: Encoding) -> Result<Vec<u8>, BodyError> {
    if bytes.len() > LIMIT {
        return Err(BodyError::TooLarge);
    }
    if encoding == Encoding::Identity {
        return Ok(bytes);
    }
    let mut plain = Vec::new();
    MultiGzDecoder::new(&bytes[..])
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut plain)
        .map_err(|_| BodyError::Invalid)?;
    if plain.len() > LIMIT {
        return Err(BodyError::TooLarge);
    }
    Ok(plain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut writer = GzEncoder::new(Vec::new(), Compression::fast());
        writer.write_all(bytes).unwrap();
        writer.finish().unwrap()
    }

    #[test]
    fn rejects_malformed_paths() {
        for path in [
            "/",
            "/v1/logs/",
            "/v1/logs?x",
            "/v1/profiles",
            "//elsewhere",
        ] {
            assert!(Signal::parse(path).is_none());
        }
    }

    #[test]
    fn accepts_only_supported_protobuf_encodings() {
        assert_eq!(encoding(PROTOBUF, None), Some(Encoding::Identity));
        assert_eq!(encoding(PROTOBUF, Some("GZip")), Some(Encoding::Gzip));
        assert_eq!(encoding(PROTOBUF, Some("gzip, gzip")), None);
        assert_eq!(encoding("application/json", None), None);
    }

    #[test]
    fn bounds_wire_and_expanded_sizes_and_checks_all_members() {
        let data = vec![42; LIMIT];
        assert_eq!(decode(data.clone(), Encoding::Identity).unwrap(), data);
        assert_eq!(
            decode(vec![0; LIMIT + 1], Encoding::Identity),
            Err(BodyError::TooLarge)
        );
        let mut compressed = gzip(&data);
        assert_eq!(decode(compressed.clone(), Encoding::Gzip).unwrap(), data);
        compressed.extend(gzip(b"x"));
        assert_eq!(decode(compressed, Encoding::Gzip), Err(BodyError::TooLarge));
        let mut broken = gzip(b"payload");
        broken.pop();
        assert_eq!(decode(broken, Encoding::Gzip), Err(BodyError::Invalid));
    }
}
