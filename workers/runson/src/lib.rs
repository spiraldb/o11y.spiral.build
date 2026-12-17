//! RunsOn OTLP/HTTP to a single o11y Project sink. Only the signal comes from the caller.
#![cfg(any(target_arch = "wasm32", test))]

#[cfg(target_arch = "wasm32")]
mod edge;

use flate2::read::MultiGzDecoder;
use std::io::Read;
use subtle::ConstantTimeEq;

const LIMIT: usize = 1024 * 1024;
const PROTOBUF: &str = "application/x-protobuf";

fn authorized(expected: &str, presented: &str) -> bool {
    // RunsOn can read the header. Require a dedicated, randomly generated 32-byte hex key.
    expected.len() == 64
        && expected.bytes().all(|b| b.is_ascii_hexdigit())
        && bool::from(expected.as_bytes().ct_eq(presented.as_bytes()))
}

fn signal_path(path: &str) -> bool {
    matches!(path, "/v1/logs" | "/v1/traces" | "/v1/metrics")
}

fn endpoint(project: &str, tag: &str, workload: &str, path: &str) -> Option<String> {
    // Match the Project sink's resource ID grammar and exclude URL dot segments.
    let valid_id = |s: &str| {
        (1..=128).contains(&s.len())
            && !matches!(s, "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    };
    if !valid_id(project)
        || tag.len() != 4
        || !tag
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        || !workload.starts_with("work_")
        || !valid_id(workload)
        || !signal_path(path)
    {
        return None;
    }
    Some(format!(
        "https://o11y.spiral.build/projects/{project}/sinks/{tag}/workloads/{workload}{path}"
    ))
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
    fn key_must_be_configured_and_exact() {
        let key = "ab".repeat(32);
        assert!(authorized(&key, &key));
        assert!(!authorized("", ""));
        assert!(!authorized("placeholder", "placeholder"));
        assert!(!authorized(&key, &key.to_uppercase()));
        assert!(!authorized(&key, &format!("{key}, {key}")));
    }

    #[test]
    fn only_the_signal_is_selectable() {
        for signal in ["logs", "traces", "metrics"] {
            let path = format!("/v1/{signal}");
            assert_eq!(
                endpoint("proj_A", "a0bc", "work_B", &path).unwrap(),
                format!(
                    "https://o11y.spiral.build/projects/proj_A/sinks/a0bc/workloads/work_B{path}"
                )
            );
        }
        for path in [
            "/",
            "/v1/logs/",
            "/v1/logs?x",
            "/v1/profiles",
            "//elsewhere",
        ] {
            assert!(endpoint("proj_A", "a0bc", "work_B", path).is_none());
        }
        for bad in ["", "..", "../app", "%2f", "foo?bar", "foo#fragment"] {
            assert!(endpoint(bad, "a0bc", "work_B", "/v1/logs").is_none());
        }
        assert!(endpoint("proj_A", "ABCD", "work_B", "/v1/logs").is_none());
        assert!(endpoint("proj_A", "a0bc", "work_/B", "/v1/logs").is_none());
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
