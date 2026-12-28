//! Log output for processes whose app can die first.
//!
//! The standard macros panic when the pipe is closed, and write each fragment
//! of a line separately.

use std::{
    fmt,
    io::Write as _,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

/// One `write` per line, so that lines of processes sharing the pipe stay whole.
fn write_line(mut output: impl std::io::Write, line: fmt::Arguments<'_>) {
    let line = format!("{line}\n");
    let _ = output.write_all(line.as_bytes());
}

#[doc(hidden)]
pub fn stderr_line(line: fmt::Arguments<'_>) {
    write_line(std::io::stderr().lock(), line);
}

#[doc(hidden)]
pub fn stdout_line(line: fmt::Arguments<'_>) {
    let mut output = std::io::stdout().lock();
    write_line(&mut output, line);
    let _ = output.flush();
}

/// `std::eprintln!` that ignores a closed pipe. Import it with
/// `#[macro_use] extern crate portwyn_core` to replace the standard one.
#[macro_export]
macro_rules! eprintln {
    () => { $crate::log::stderr_line(format_args!("")) };
    ($($argument:tt)*) => { $crate::log::stderr_line(format_args!($($argument)*)) };
}

/// `std::println!` that ignores a closed pipe.
#[macro_export]
macro_rules! println {
    () => { $crate::log::stdout_line(format_args!("")) };
    ($($argument:tt)*) => { $crate::log::stdout_line(format_args!($($argument)*)) };
}

/// Lines one place may print before it is held to one a minute.
const FREE_LINES: u64 = 16;
const LIMITED_INTERVAL: Duration = Duration::from_secs(60);

/// Keeps a repeated failure from filling the log.
#[derive(Debug, Default)]
pub struct LineLimit(Mutex<LineCount>);

#[derive(Debug, Default)]
struct LineCount {
    seen: u64,
    skipped: u64,
    last: Option<Instant>,
}

impl LineLimit {
    #[must_use]
    pub const fn new() -> Self {
        Self(Mutex::new(LineCount {
            seen: 0,
            skipped: 0,
            last: None,
        }))
    }

    /// Some if this line may be printed, with the number skipped before it.
    pub fn pass(&self, now: Instant) -> Option<u64> {
        let mut count = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        count.seen += 1;
        if count.seen > FREE_LINES
            && count
                .last
                .is_some_and(|last| now.duration_since(last) < LIMITED_INTERVAL)
        {
            count.skipped += 1;
            return None;
        }
        count.last = Some(now);
        Some(std::mem::take(&mut count.skipped))
    }
}

/// [`eprintln!`] for a failure a program can cause again and again.
#[macro_export]
macro_rules! eprintln_limited {
    ($($argument:tt)*) => {{
        static LIMIT: $crate::log::LineLimit = $crate::log::LineLimit::new();
        match LIMIT.pass(::std::time::Instant::now()) {
            None => {}
            Some(0) => $crate::eprintln!($($argument)*),
            Some(skipped) => $crate::eprintln!(
                "{} ({skipped} more since the last line)",
                format_args!($($argument)*)
            ),
        }
    }};
}

#[cfg(test)]
mod tests {
    use super::{FREE_LINES, LIMITED_INTERVAL, LineLimit, write_line};

    #[test]
    fn a_repeated_line_drops_to_one_a_minute() {
        let limit = LineLimit::new();
        let start = std::time::Instant::now();
        for _ in 0..FREE_LINES {
            assert_eq!(limit.pass(start), Some(0));
        }
        for _ in 0..1000 {
            assert_eq!(limit.pass(start), None);
        }
        assert_eq!(limit.pass(start + LIMITED_INTERVAL), Some(1000));
        assert_eq!(limit.pass(start + LIMITED_INTERVAL), None);
    }

    #[test]
    fn a_line_is_one_write_and_a_closed_pipe_is_ignored() {
        struct Closed(Vec<String>);
        impl std::io::Write for Closed {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.push(String::from_utf8(bytes.to_vec()).unwrap());
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut pipe = Closed(Vec::new());
        write_line(&mut pipe, format_args!("a={} b={}", 1, 2));
        assert_eq!(pipe.0, ["a=1 b=2\n"]);
    }
}
