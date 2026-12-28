//! Bounded service reads through the same hardened, cancellable curl runner.
use anyhow::{Context, Result, bail, ensure};
use std::{path::Path, time::Duration};
pub(crate) fn base() -> Option<&'static str> {
    #[cfg(test)]
    if let Some(base) = tests::BASE.get() {
        return Some(base);
    }
    crate::telemetry_upload::summary_endpoint().and_then(|s| s.strip_suffix("/v1/events"))
}
pub(crate) fn fetch(
    directory: &Path,
    path: &str,
    max: u64,
    allowed: &dyn Fn() -> bool,
) -> Result<tempfile::NamedTempFile> {
    fetch_from(directory, path, None, max, allowed)?.context("service download rejected")
}
/// Bytes from `from` to the end of a service object (an appended tail), or
/// `None` when the server has no such range or sends only whole objects.
pub(crate) fn fetch_tail(
    directory: &Path,
    path: &str,
    from: u64,
    max: u64,
    allowed: &dyn Fn() -> bool,
) -> Result<Option<tempfile::NamedTempFile>> {
    fetch_from(directory, path, Some(from), max, allowed)
}
/// Nothing resumes a whole object, so a 1 Mbit/s line must finish it too. A
/// stalled transfer ends by its speed.
fn time_limit(max: u64) -> u64 {
    (max / (100 * 1024)).max(180)
}
fn fetch_from(
    directory: &Path,
    path: &str,
    from: Option<u64>,
    max: u64,
    allowed: &dyn Fn() -> bool,
) -> Result<Option<tempfile::NamedTempFile>> {
    let seconds = time_limit(max);
    let base = base().ok_or_else(|| anyhow::anyhow!("service unavailable"))?;
    let endpoint = format!("{base}{path}");
    crate::telemetry_store::validate_endpoint(&endpoint)?;
    crate::private_storage::private_dir(directory)?;
    let file = tempfile::NamedTempFile::new_in(directory)?;
    let mut command = portwyn_host_tools::env::command("/usr/bin/curl");
    command
        .args([
            "--disable",
            "--silent",
            "--fail",
            "--proto",
            crate::telemetry_upload::curl_protocol(&endpoint),
            "--connect-timeout",
            "5",
            "--max-time",
            &seconds.to_string(),
            "--speed-limit",
            "1024",
            "--speed-time",
            "60",
            "--max-redirs",
            "0",
            "--limit-rate",
            "4m",
            "--max-filesize",
            &max.to_string(),
            "--output",
        ])
        .arg(file.path())
        .args(["--write-out", "%{http_code}"]);
    if let Some(from) = from {
        command.args(["--range", &format!("{from}-")]);
    }
    command.arg(endpoint);
    let (exit, status) = crate::telemetry_store::run_curl_with_exit(
        &mut command,
        &[],
        allowed,
        Duration::from_secs(seconds + 1),
    )?;
    match (from, exit, status) {
        (None, Some(0), Some(200)) | (Some(_), Some(0), Some(206)) => {}
        // curl exits 63 when a whole object is over the tail's size limit.
        (Some(_), Some(0 | 63), Some(200)) | (Some(_), Some(22), Some(416)) => return Ok(None),
        _ => bail!("service download rejected"),
    }
    ensure!(
        file.as_file().metadata()?.len() <= max,
        "service download rejected"
    );
    Ok(Some(file))
}

/// A service on this Mac that answers each request in turn, for tests.
#[cfg(test)]
pub(crate) mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    thread_local! {
        pub(super) static BASE: std::cell::Cell<Option<&'static str>> =
            const { std::cell::Cell::new(None) };
        static UNANSWERED: std::cell::RefCell<Arc<AtomicUsize>> = std::cell::RefCell::default();
    }

    #[test]
    fn a_slow_line_can_finish_a_large_download() {
        // Bytes a second at 1 Mbit/s.
        const SLOW: u64 = 125_000;
        for size in [64 << 20, 256 << 20, 1 << 30] {
            assert!(super::time_limit(size) >= size / SLOW);
        }
        assert_eq!(super::time_limit(4096), 180);
    }

    /// Requests the last service of this thread still waits for.
    pub(crate) fn unanswered() -> usize {
        UNANSWERED.with_borrow(|left| left.load(Ordering::SeqCst))
    }

    /// Gives this thread a service with these answers: status and body. An
    /// answer of 0 closes the connection. Join to get each request's range.
    pub(crate) fn serve(
        answers: Vec<(u16, Vec<u8>)>,
    ) -> std::thread::JoinHandle<Vec<Option<String>>> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        BASE.set(Some(Box::leak(base.into_boxed_str())));
        let left = Arc::new(AtomicUsize::new(answers.len()));
        UNANSWERED.set(Arc::clone(&left));
        std::thread::spawn(move || {
            answers
                .into_iter()
                .map(|(status, body)| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let range = BufReader::new(stream.try_clone().unwrap())
                        .lines()
                        .map(Result::unwrap)
                        .take_while(|line| !line.is_empty())
                        .filter_map(|line| line.strip_prefix("Range: ").map(str::to_owned))
                        .last();
                    if status != 0 {
                        let head = format!(
                            "HTTP/1.1 {status} x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        // curl may hang up first when the body is too large.
                        let _ = stream.write_all(&[head.as_bytes(), &body].concat());
                    }
                    left.fetch_sub(1, Ordering::SeqCst);
                    range
                })
                .collect()
        })
    }
}
