//! Rotate a private token file for a stock Collector's bearertokenauth extension.
//! See docs/collector-credentials.md for explicit Workload authentication with GCP or a private key.
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

use spiral::auth::{
    GcpAuthProvider, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenSource, token_endpoint,
};
use spiral::http::default_http_client;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const ATTEMPTS: u32 = 5;

fn private_directory(path: &Path) -> Result<(), &'static str> {
    let metadata = fs::symlink_metadata(path).map_err(|_| "token directory must already exist")?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err("token directory must be a real private directory (0700)");
    }
    Ok(())
}

fn replace_token(directory: &Path, token: &str) -> Result<(), &'static str> {
    if token.is_empty() || token.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return Err("SDK returned an invalid bearer token");
    }
    private_directory(directory)?;
    let temporary = directory.join(format!(".token-{}", Uuid::new_v4()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|_| "private token creation failed")?;
        file.write_all(token.as_bytes())
            .map_err(|_| "token write failed")?;
        file.sync_all().map_err(|_| "token sync failed")?;
        fs::rename(&temporary, directory.join("access.token"))
            .map_err(|_| "token replacement failed")?;
        File::open(directory)
            .and_then(|file| file.sync_all())
            .map_err(|_| "token directory sync failed")
    })();
    let _ = fs::remove_file(temporary);
    result
}

fn refresh_delay(lifetime: Duration) -> Result<Duration, &'static str> {
    if lifetime < Duration::from_secs(10) {
        return Err("SDK returned a token with less than 10 seconds remaining");
    }
    // The authorization server chooses the lifetime (including short-lived producer tokens).
    // Refresh halfway through the remaining lifetime, with a five-minute maximum interval.
    Ok((lifetime / 2).min(Duration::from_secs(300)))
}

async fn renew(provider: TokenSource, directory: &Path) -> Result<(), &'static str> {
    loop {
        let mut next = None;
        for attempt in 0..ATTEMPTS {
            match timeout(REQUEST_TIMEOUT, provider.token()).await {
                Ok(Ok(Some(token))) => {
                    let delay = refresh_delay(
                        token
                            .remaining_lifetime()
                            .map_err(|_| "SDK token expiry unavailable")?,
                    )?;
                    replace_token(directory, token.expose_secret())?;
                    eprintln!("Collector token file renewed");
                    next = Some(delay);
                    break;
                }
                _ if attempt + 1 < ATTEMPTS => {
                    eprintln!("Token exchange unavailable; bounded retry");
                    sleep(Duration::from_secs(1 << attempt)).await;
                }
                _ => return Err("token exchange failed after five bounded attempts"),
            }
        }
        sleep(next.ok_or("token renewal failed")?).await;
    }
}

#[tokio::main]
async fn main() -> Result<(), &'static str> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [
        auth_url,
        workload_id,
        credential,
        sink_audience,
        output_directory,
    ] = args.as_slice()
    else {
        return Err(
            "usage: renew_collector_token AUTH_URL WORKLOAD_ID [--gcp | PRIVATE_JWK_PATH] EXACT_HTTPS_SINK_AUDIENCE PRIVATE_TOKEN_DIRECTORY",
        );
    };
    if !workload_id.starts_with("work_") {
        return Err("an explicit Workload identity (work_) is required");
    }
    let audience: reqwest::Url = sink_audience
        .parse()
        .map_err(|_| "invalid sink audience URL")?;
    let path = audience
        .path()
        .strip_prefix("/sinks/")
        .ok_or("audience must be an exact /sinks/UUID URL")?;
    if audience.scheme() != "https"
        || audience.host_str().is_none()
        || !audience.username().is_empty()
        || audience.password().is_some()
        || audience.query().is_some()
        || audience.fragment().is_some()
        || Uuid::parse_str(path).is_err()
    {
        return Err("audience must be an exact HTTPS /sinks/UUID URL");
    }
    let directory = Path::new(output_directory);
    private_directory(directory)?;
    let auth_url: reqwest::Url = auth_url.parse().map_err(|_| "invalid auth URL")?;
    if auth_url.scheme() != "https"
        || auth_url.host_str().is_none()
        || !auth_url.username().is_empty()
        || auth_url.password().is_some()
    {
        return Err("auth URL must use HTTPS without embedded credentials");
    }
    let client = default_http_client().map_err(|_| "HTTP setup failed")?;
    let provider = if credential == "--gcp" {
        let endpoint = token_endpoint(&auth_url).map_err(|_| "invalid auth token endpoint")?;
        GcpAuthProvider::new(client, endpoint, workload_id.clone())
            .with_resource(sink_audience)
            .into()
    } else {
        let metadata =
            fs::symlink_metadata(credential).map_err(|_| "private Workload JWK unavailable")?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
            return Err("Workload JWK must be a real private file (0600)");
        }
        let key = fs::read_to_string(credential).map_err(|_| "private Workload JWK unavailable")?;
        let credentials = PrivateKeyCredentials::from_jwk(workload_id.clone(), &key)
            .map_err(|_| "invalid Workload JWK")?;
        PrivateKeyJwtProvider::new(client, &auth_url)
            .map_err(|_| "credential provider setup failed")?
            .with_credentials(credentials)
            .with_resource(sink_audience)
            .into()
    };
    let mut terminate =
        signal(SignalKind::terminate()).map_err(|_| "SIGTERM handler unavailable")?;
    tokio::select! {
        result = renew(provider, directory) => result,
        _ = tokio::signal::ctrl_c() => Ok(()),
        _ = terminate.recv() => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{private_directory, refresh_delay, replace_token};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use uuid::Uuid;

    #[test]
    fn atomic_replacement_is_private_and_rejects_invalid_tokens() {
        let path = std::env::temp_dir().join(format!("o11y-token-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        replace_token(&path, "first-token").unwrap();
        replace_token(&path, "second-token").unwrap();
        assert_eq!(
            fs::read_to_string(path.join("access.token")).unwrap(),
            "second-token"
        );
        assert_eq!(
            fs::metadata(path.join("access.token"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(replace_token(&path, "bad\ntoken").is_err());
        assert_eq!(fs::read_dir(&path).unwrap().count(), 1);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_directory(&path).is_err());
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn refresh_adapts_to_short_producer_tokens_without_busy_polling() {
        assert!(refresh_delay(Duration::from_secs(9)).is_err());
        assert_eq!(
            refresh_delay(Duration::from_secs(10)).unwrap(),
            Duration::from_secs(5)
        );
        assert_eq!(
            refresh_delay(Duration::from_secs(59)).unwrap(),
            Duration::from_millis(29_500)
        );
        assert_eq!(
            refresh_delay(Duration::from_secs(150)).unwrap(),
            Duration::from_secs(75)
        );
        assert_eq!(
            refresh_delay(Duration::from_secs(3600)).unwrap(),
            Duration::from_secs(300)
        );
    }
}
