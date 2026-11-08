use crate::{QueryError, Result};
use o11y_admission::AdmissionPermit;
use std::{path::PathBuf, process::Stdio, sync::Arc, time::Instant};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::oneshot,
};

async fn drain(reader: impl AsyncRead + Unpin, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| QueryError::Unavailable)?;
    if bytes.len() > limit {
        return Err(QueryError::BudgetExceeded);
    }
    Ok(bytes)
}

pub(crate) async fn run(
    path: Arc<PathBuf>,
    args: Vec<String>,
    input: Vec<u8>,
    deadline: Instant,
    output_limit: usize,
    permit: Arc<AdmissionPermit>,
) -> Result<Vec<u8>> {
    // A detached supervisor owns the child. Dropping this request closes cancellation, rather
    // than dropping a wait future and leaving a zombie. It kills AND reaps before terminating.
    let (cancel, cancelled) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let _permit = permit;
        let mut child = Command::new(path.as_ref())
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| QueryError::Unavailable)?;
        let mut stdin = child.stdin.take().ok_or(QueryError::Unavailable)?;
        let stdout = child.stdout.take().ok_or(QueryError::Unavailable)?;
        let stderr = child.stderr.take().ok_or(QueryError::Unavailable)?;
        let result = {
            let exchange = async {
                let write = async {
                    stdin
                        .write_all(&input)
                        .await
                        .map_err(|_| QueryError::Unavailable)?;
                    stdin
                        .shutdown()
                        .await
                        .map_err(|_| QueryError::Unavailable)?;
                    drop(stdin);
                    Ok(())
                };
                let (_, stdout, stderr) =
                    tokio::try_join!(write, drain(stdout, output_limit), drain(stderr, 4096))?;
                let status = child.wait().await.map_err(|_| QueryError::Unavailable)?;
                if status.success() {
                    if !stderr.is_empty() {
                        return Err(QueryError::Corrupt);
                    }
                    Ok(stdout)
                } else {
                    if !stdout.is_empty() {
                        return Err(QueryError::Corrupt);
                    }
                    Err(worker_error(&stderr))
                }
            };
            tokio::select! {
                biased;
                _ = cancelled => Err(QueryError::Unavailable),
                _ = tokio::time::sleep_until(deadline.into()) => Err(QueryError::DeadlineExceeded),
                result = exchange => result,
            }
        };
        if result.is_err() {
            let _ = child.start_kill();
        }
        let _ = child.wait().await;
        result
    });
    let result = task.await.map_err(|_| QueryError::Unavailable)?;
    drop(cancel);
    result
}
fn worker_error(bytes: &[u8]) -> QueryError {
    match bytes {
        b"invalid_options\n" | b"invalid_query\n" => QueryError::Invalid,
        b"unsupported_metric\n"
        | b"unsupported_selector\n"
        | b"missing_descriptor\n"
        | b"ambiguous_series\n"
        | b"conflicting_duplicate\n"
        | b"timestamp_collision\n" => QueryError::Unsupported,
        b"input_limit\n" | b"output_limit\n" => QueryError::BudgetExceeded,
        b"deadline_exceeded\n" => QueryError::DeadlineExceeded,
        b"invalid_input\n" | b"incomplete_input\n" => QueryError::Corrupt,
        _ => QueryError::Unavailable,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use o11y_admission::{AdmissionGate, AdmissionKey, AdmissionLimits};
    use o11y_model::ClientId;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        sync::atomic::{AtomicU64, Ordering},
        time::Duration,
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture(PathBuf);
    impl Fixture {
        fn new(body: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "o11y-child-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            fs::write(path.join("child"), format!("#!/usr/bin/python3\n{body}\n")).unwrap();
            fs::set_permissions(path.join("child"), fs::Permissions::from_mode(0o700)).unwrap();
            Self(path)
        }
        fn executable(&self) -> Arc<PathBuf> {
            Arc::new(self.0.join("child"))
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn gate() -> AdmissionGate {
        AdmissionGate::new(AdmissionLimits {
            global: 1,
            per_installation: 1,
            per_sink: None,
        })
        .unwrap()
    }
    fn key() -> AdmissionKey {
        AdmissionKey::new(ClientId::from("inst_child"), None).unwrap()
    }
    fn permit() -> Arc<AdmissionPermit> {
        Arc::new(gate().try_acquire(key()).unwrap())
    }
    #[tokio::test]
    async fn stdin_closed_environment_cleared_and_unknown_errors_redacted() {
        let fixture = Fixture::new(
            "import os,sys\nassert 'HOME' not in os.environ\nassert sys.stdin.buffer.read() == b'bounded'\nsys.stdout.write('ok')",
        );
        assert_eq!(
            run(
                fixture.executable(),
                vec![],
                b"bounded".to_vec(),
                Instant::now() + Duration::from_secs(2),
                100,
                permit()
            )
            .await
            .unwrap(),
            b"ok"
        );
        let fixture =
            Fixture::new("import sys\nsys.stderr.write('private-credential-payload')\nsys.exit(1)");
        let error = run(
            fixture.executable(),
            vec![],
            vec![],
            Instant::now() + Duration::from_secs(2),
            100,
            permit(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, QueryError::Unavailable);
        assert!(!format!("{error:?} {error}").contains("private"));
    }
    #[tokio::test]
    async fn data_policy_rejections_are_unsupported_but_malformed_input_is_corrupt() {
        for (code, expected) in [
            ("ambiguous_series\n", QueryError::Unsupported),
            ("conflicting_duplicate\n", QueryError::Unsupported),
            ("timestamp_collision\n", QueryError::Unsupported),
            ("invalid_input\n", QueryError::Corrupt),
            ("incomplete_input\n", QueryError::Corrupt),
        ] {
            let fixture = Fixture::new(&format!(
                "import sys\nsys.stderr.write({code:?})\nsys.exit(1)"
            ));
            assert_eq!(
                run(
                    fixture.executable(),
                    vec![],
                    vec![],
                    Instant::now() + Duration::from_secs(2),
                    100,
                    permit()
                )
                .await
                .unwrap_err(),
                expected
            );
        }
    }
    #[tokio::test]
    async fn output_and_stderr_overflow_and_closed_stdin_are_bounded() {
        for body in [
            "import sys\nsys.stdout.write('x'*10000)",
            "import sys\nsys.stderr.write('x'*10000)",
        ] {
            let fixture = Fixture::new(body);
            assert_eq!(
                run(
                    fixture.executable(),
                    vec![],
                    vec![],
                    Instant::now() + Duration::from_secs(2),
                    100,
                    permit()
                )
                .await
                .unwrap_err(),
                QueryError::BudgetExceeded
            );
        }
        let fixture = Fixture::new("import os,time\nos.close(0)\ntime.sleep(5)");
        assert_eq!(
            run(
                fixture.executable(),
                vec![],
                vec![0; 1024 * 1024],
                Instant::now() + Duration::from_secs(2),
                100,
                permit()
            )
            .await
            .unwrap_err(),
            QueryError::Unavailable
        );
    }
    async fn gone(path: &PathBuf) {
        let pid = fs::read_to_string(path).unwrap();
        for _ in 0..100 {
            if !std::process::Command::new("/bin/kill")
                .args(["-0", pid.trim()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("child was not reaped");
    }
    #[tokio::test]
    async fn deadline_and_caller_cancellation_kill_and_reap() {
        for (cancel, read_stdin) in [(false, false), (true, false), (false, true), (true, true)] {
            let read = if read_stdin {
                "sys.stdin.buffer.read()\n"
            } else {
                ""
            };
            let fixture = Fixture::new(&format!(
                "import os,sys,time\nopen(sys.argv[1],'w').write(str(os.getpid()))\n{read}time.sleep(30)"
            ));
            let pid_path = fixture.0.join("pid");
            let admission = gate();
            let permit = Arc::new(admission.try_acquire(key()).unwrap());
            let deadline = Instant::now() + Duration::from_millis(if cancel { 2000 } else { 200 });
            let task = tokio::spawn(run(
                fixture.executable(),
                vec![pid_path.to_str().unwrap().into()],
                vec![0; 1024 * 1024],
                deadline,
                100,
                permit,
            ));
            for _ in 0..100 {
                if pid_path.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(pid_path.exists());
            assert!(
                admission.try_acquire(key()).is_err(),
                "child keeps its scoped capacity"
            );
            if cancel {
                task.abort();
                let _ = task.await;
            } else {
                assert_eq!(
                    task.await.unwrap().unwrap_err(),
                    QueryError::DeadlineExceeded
                );
            }
            gone(&pid_path).await;
            let mut released = false;
            for _ in 0..100 {
                if admission.try_acquire(key()).is_ok() {
                    released = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(released, "scoped capacity returns after child reaping");
        }
    }
}
