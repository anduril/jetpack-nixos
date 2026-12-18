//! Helpers that turn raw child-process and serial bytes into log lines.

use std::path::Path;

/// Splits a byte stream into lines. Both `\n` and `\r` end a line (tools
/// that draw progress use bare `\r`), empty lines are dropped, and invalid
/// UTF-8 is replaced lossily. Bytes after the last terminator stay pending
/// until more input arrives or the caller takes them.
#[derive(Debug, Default)]
pub(crate) struct LineSplitter {
    pending: Vec<u8>,
}

impl LineSplitter {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Appends `bytes` and returns every line completed by them.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for &byte in bytes {
            if byte == b'\n' || byte == b'\r' {
                if let Some(line) = self.take_pending() {
                    lines.push(line);
                }
            } else {
                self.pending.push(byte);
            }
        }
        lines
    }

    /// Returns the unterminated tail, if any, and clears it.
    pub(crate) fn take_pending(&mut self) -> Option<String> {
        if self.pending.is_empty() {
            return None;
        }
        let line = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        Some(line)
    }
}

const MAX_SERIAL_LINE: usize = 64 * 1024;

/// Splits serial bytes into lines that end in `\n`. Unlike `LineSplitter`
/// it keeps the terminator, any `\r` and empty lines, because the fuse
/// validators match on the raw line. A line longer than 64 KiB is cut so a
/// device that never sends a newline cannot grow the buffer without bound.
#[derive(Debug, Default)]
pub(crate) struct SerialLines {
    pending: Vec<u8>,
}

impl SerialLines {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Appends `bytes` and returns every line completed by them.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut lines = Vec::new();
        for &byte in bytes {
            self.pending.push(byte);
            if byte == b'\n' || self.pending.len() >= MAX_SERIAL_LINE {
                lines.push(std::mem::take(&mut self.pending));
            }
        }
        lines
    }

    /// Returns the unterminated tail, if any, and clears it.
    pub(crate) fn take_pending(&mut self) -> Option<Vec<u8>> {
        (!self.pending.is_empty()).then(|| std::mem::take(&mut self.pending))
    }
}

/// Names a tool in log records by its file name.
pub(crate) fn tool_target(tool: &Path) -> String {
    tool.file_name()
        .unwrap_or(tool.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_lines_keep_terminators_carriage_returns_and_empty_lines() {
        let mut lines = SerialLines::new();
        assert_eq!(
            lines.push(b"one\r\n\r\ntwo\nthr"),
            vec![b"one\r\n".to_vec(), b"\r\n".to_vec(), b"two\n".to_vec()]
        );
        assert_eq!(lines.push(b"ee\n"), vec![b"three\n".to_vec()]);
        assert_eq!(lines.take_pending(), None);
    }

    #[test]
    fn serial_lines_hold_an_unterminated_tail_until_taken() {
        let mut lines = SerialLines::new();
        assert!(lines.push(b"login: ").is_empty());
        assert_eq!(lines.take_pending(), Some(b"login: ".to_vec()));
        assert_eq!(lines.take_pending(), None);
    }

    #[test]
    fn serial_lines_cut_a_line_that_never_ends() {
        let mut lines = SerialLines::new();
        let long = vec![b'x'; MAX_SERIAL_LINE + 10];
        let out = lines.push(&long);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), MAX_SERIAL_LINE);
        assert_eq!(lines.take_pending().map(|tail| tail.len()), Some(10));
    }

    #[test]
    fn push_returns_only_terminated_lines() {
        let mut splitter = LineSplitter::new();
        assert_eq!(splitter.push(b"one\ntwo\nthr"), vec!["one", "two"]);
        assert_eq!(splitter.push(b"ee\n"), vec!["three"]);
        assert_eq!(splitter.take_pending(), None);
    }

    #[test]
    fn carriage_return_and_crlf_terminate_lines_without_empty_records() {
        let mut splitter = LineSplitter::new();
        assert_eq!(
            splitter.push(b"10%\r50%\r\n100%\n"),
            vec!["10%", "50%", "100%"]
        );
    }

    #[test]
    fn take_pending_returns_unterminated_tail_once() {
        let mut splitter = LineSplitter::new();
        assert!(splitter.push(b"Proceed (Yes/No) ").is_empty());
        assert_eq!(
            splitter.take_pending().as_deref(),
            Some("Proceed (Yes/No) ")
        );
        assert_eq!(splitter.take_pending(), None);
    }

    #[test]
    fn invalid_utf8_is_replaced() {
        let mut splitter = LineSplitter::new();
        assert_eq!(splitter.push(b"a\xffb\n"), vec!["a\u{fffd}b"]);
    }

    #[test]
    fn blank_lines_are_dropped() {
        let mut splitter = LineSplitter::new();
        assert_eq!(splitter.push(b"\n\n  \nx\n"), vec!["  ", "x"]);
    }
}
