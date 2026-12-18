//! Shared Jetson types. Chip family, ECID, fuselevel, and boot-auth
//! live here so the rest of the crate imports a single path regardless
//! of which submodule defines each type.

pub mod ecid;
pub use ecid::{BootAuth, Ecid, EcidError, EcidInfo, FuseLevel};

use std::io;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::str::FromStr;
use std::time::Duration;

use thiserror::Error;

/// Errors produced by any helper that shells out to an external tool. One
/// subprocess invocation produces one variant; aggregators (e.g. the
/// chkbdinfo field-scrape helpers) collapse multiple into `Multi`.
#[derive(Debug, Error)]
pub enum ToolError {
    #[error("I/O while running {tool}")]
    Io {
        tool: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("{tool} exited with {status}")]
    NonZeroExit {
        tool: PathBuf,
        status: ExitStatus,
        log: Vec<u8>,
    },

    #[error("{tool} did not finish within {timeout:?}")]
    TimedOut {
        tool: PathBuf,
        timeout: Duration,
        log: Vec<u8>,
    },

    #[error("{tool} wrote more than {limit} bytes of output")]
    OutputTooLarge {
        tool: PathBuf,
        limit: usize,
        log: Vec<u8>,
    },

    #[error("unexpected output from {tool}: {reason}")]
    BadOutput {
        tool: PathBuf,
        reason: String,
        log: Vec<u8>,
    },

    #[error("multiple tool errors ({} failures): {}", .0.len(), describe_multi(.0))]
    Multi(Vec<ToolError>),
}

/// Joins the messages of `errors`, collapsing identical ones into one
/// message with a repeat count so eleven identical failures stay readable.
fn describe_multi(errors: &[ToolError]) -> String {
    let mut distinct: Vec<(String, usize)> = Vec::new();
    for error in errors {
        let message = error.to_string();
        match distinct.iter_mut().find(|(seen, _)| *seen == message) {
            Some((_, count)) => *count += 1,
            None => distinct.push((message, 1)),
        }
    }
    distinct
        .into_iter()
        .map(|(message, count)| {
            if count > 1 {
                format!("{message} (x{count})")
            } else {
                message
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

impl ToolError {
    /// Returns, for every failed or unparseable tool run in this error, the
    /// tool's file name and the last `max_lines` lines of its captured
    /// output. Runs that captured nothing (I/O errors) are omitted.
    pub fn output_tails(&self, max_lines: usize) -> Vec<(String, Vec<String>)> {
        match self {
            ToolError::NonZeroExit { tool, log, .. }
            | ToolError::TimedOut { tool, log, .. }
            | ToolError::OutputTooLarge { tool, log, .. }
            | ToolError::BadOutput { tool, log, .. } => {
                let mut splitter = crate::output::LineSplitter::new();
                let mut lines = splitter.push(log);
                lines.extend(splitter.take_pending());
                let start = lines.len().saturating_sub(max_lines);
                vec![(crate::output::tool_target(tool), lines.split_off(start))]
            }
            ToolError::Io { .. } => Vec::new(),
            ToolError::Multi(errors) => errors
                .iter()
                .flat_map(|error| error.output_tails(max_lines))
                .collect(),
        }
    }
}

#[derive(Debug, Error)]
pub enum ChipError {
    #[error("Unknown chip {0:#04x}")]
    UnknownChip(u8),

    #[error("Chip parse error: {0}")]
    ParseError(String),
}

/// Tegra chip family. The discriminants are the chip ids that the BSP's
/// tegrarcm and flash.sh use.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Chip {
    T194 = 0x19,
    T234 = 0x23,
    T264 = 0x26,
}

impl std::convert::TryFrom<u8> for Chip {
    type Error = ChipError;
    fn try_from(value: u8) -> Result<Chip, Self::Error> {
        match value {
            0x19 => Ok(Chip::T194),
            0x23 => Ok(Chip::T234),
            0x26 => Ok(Chip::T264),
            c => Err(ChipError::UnknownChip(c)),
        }
    }
}

impl std::convert::From<Chip> for u8 {
    fn from(chip: Chip) -> Self {
        chip as Self
    }
}

impl std::fmt::LowerHex for Chip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::LowerHex::fmt(&(*self as u8), f)
    }
}

impl std::fmt::UpperHex for Chip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::UpperHex::fmt(&(*self as u8), f)
    }
}

impl std::fmt::Display for Chip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#04x}", self)
    }
}

impl std::fmt::Debug for Chip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Chip::T194 => "Tegra 194 (Xavier)",
            Chip::T234 => "Tegra 234 (Orin)",
            Chip::T264 => "Tegra 264 (Thor)",
        })
    }
}

impl FromStr for Chip {
    type Err = ChipError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hex = s
            .strip_prefix("0x")
            .ok_or_else(|| ChipError::ParseError(format!("expected 0x prefix, got {s:?}")))?;
        Self::from_str_radix(hex, 16)
    }
}

impl Chip {
    pub fn from_str_radix(s: &str, radix: u32) -> Result<Self, ChipError> {
        if radix != 16 {
            return Err(ChipError::ParseError(format!(
                "expected radix 16, got {radix}"
            )));
        }
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ChipError::ParseError(format!("not a hex string: {s:?}")));
        }
        u8::from_str_radix(s, radix)
            .map_err(|e| ChipError::ParseError(e.to_string()))
            .and_then(TryFrom::try_from)
    }
}

#[cfg(test)]
mod tool_error_tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    fn non_zero_exit(log: &[u8]) -> ToolError {
        ToolError::NonZeroExit {
            tool: "/nix/store/abc-tools/bin/tegrarcm_v2".into(),
            status: ExitStatus::from_raw(1 << 8),
            log: log.to_vec(),
        }
    }

    #[test]
    fn output_tails_keep_the_last_lines_and_name_the_tool_by_file_name() {
        let tails = non_zero_exit(b"one\ntwo\nthree\nfour\n").output_tails(2);
        assert_eq!(
            tails,
            vec![(
                "tegrarcm_v2".to_string(),
                vec!["three".to_string(), "four".to_string()]
            )]
        );
    }

    #[test]
    fn output_tails_include_an_unterminated_last_line() {
        let tails = non_zero_exit(b"one\ntwo").output_tails(5);
        assert_eq!(tails[0].1, vec!["one", "two"]);
    }

    #[test]
    fn output_tails_are_empty_for_io_errors() {
        let io = ToolError::Io {
            tool: "/bin/x".into(),
            source: io::Error::other("boom"),
        };
        assert!(io.output_tails(5).is_empty());
        assert!(ToolError::Multi(Vec::new()).output_tails(5).is_empty());
    }

    #[test]
    fn multi_message_lists_distinct_errors_and_collapses_repeats() {
        let bad = ToolError::BadOutput {
            tool: "/bin/chkbdinfo".into(),
            reason: "-R chip_info.bin_bak: \"zz\" is not four colon-separated hex bytes".into(),
            log: Vec::new(),
        };
        let multi = ToolError::Multi(vec![non_zero_exit(b""), bad, non_zero_exit(b"")]);
        assert_eq!(
            multi.to_string(),
            "multiple tool errors (3 failures): /nix/store/abc-tools/bin/tegrarcm_v2 exited with exit status: 1 (x2); unexpected output from /bin/chkbdinfo: -R chip_info.bin_bak: \"zz\" is not four colon-separated hex bytes"
        );
    }

    #[test]
    fn output_tails_flatten_multi() {
        let multi = ToolError::Multi(vec![non_zero_exit(b"a\n"), non_zero_exit(b"b\n")]);
        let tails = multi.output_tails(5);
        assert_eq!(tails.len(), 2);
        assert_eq!(tails[0].1, vec!["a"]);
        assert_eq!(tails[1].1, vec!["b"]);
    }
}
