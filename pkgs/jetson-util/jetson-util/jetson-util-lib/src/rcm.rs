//! RCM-mode ECID read via tegrarcm_v2. Pure parsing of the tegrarcm
//! stdout/stderr is in `extract_br_cid`; the shell-out lives in `read`.

use std::path::Path;
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use thiserror::Error;

use crate::tool::{run_logged, MAX_TOOL_OUTPUT};
use crate::types::{Chip, Ecid, EcidError, ToolError};

const TEGRARCM_TIMEOUT: Duration = Duration::from_secs(16);

#[derive(Debug, Error)]
pub enum RcmError {
    #[error("tegrarcm_v2 failed")]
    Tegrarcm(#[source] ToolError),

    #[error("parsing BR_CID from log failed: {0}")]
    BootRomChipIdParse(String),

    #[error(transparent)]
    EcidParse(#[from] EcidError),
}

/// Reads the ECID from a Jetson in USB recovery mode and decodes it.
///
/// `chip` controls the tegrarcm invocation: T234/T264 need
/// `--new_session --chip <id>`; T194 does not accept `--new_session`.
pub fn read_ecid(tegrarcm: &Path, instance: &str, chip: Chip) -> Result<Ecid, RcmError> {
    let mut args: Vec<&str> = vec!["--instance", instance];
    let chipid = chip.to_string();
    match chip {
        Chip::T234 | Chip::T264 => {
            args.push("--new_session");
            args.push("--chip");
            args.push(&chipid);
        }
        _ => (),
    }
    args.push("--uid");

    let mut cmd = Command::new(tegrarcm);
    cmd.args(&args);
    let log =
        run_logged(cmd, tegrarcm, TEGRARCM_TIMEOUT, MAX_TOOL_OUTPUT).map_err(RcmError::Tegrarcm)?;

    let bad_output = |reason: String| {
        RcmError::Tegrarcm(ToolError::BadOutput {
            tool: tegrarcm.to_owned(),
            reason,
            log: log.clone(),
        })
    };
    let br_cid =
        extract_br_cid(&String::from_utf8_lossy(&log)).map_err(|e| bad_output(e.to_string()))?;
    br_cid.parse::<Ecid>().map_err(RcmError::EcidParse)
}

static BR_CID_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)(?:^|\s)BR_CID:\s*(0x[0-9a-fA-F]+)\s*$").expect("Bad BR_CID regex")
});

fn extract_br_cid(output: &str) -> Result<String, RcmError> {
    let found: Vec<&str> = BR_CID_REGEX
        .captures_iter(output)
        .map(|c| c.get(1).unwrap().as_str())
        .collect();
    match found.len() {
        0 => Err(RcmError::BootRomChipIdParse("no BR_CID found".into())),
        1 => Ok(found[0].to_string()),
        n => Err(RcmError::BootRomChipIdParse(format!(
            "expected exactly one BR_CID, found {n}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_plain_line() {
        let out = "some\nBR_CID: 0x8012345678\nmore\n";
        assert_eq!(extract_br_cid(out).unwrap(), "0x8012345678");
    }

    #[test]
    fn extracts_with_leading_whitespace() {
        let out = "  BR_CID: 0x8012345678\n";
        assert_eq!(extract_br_cid(out).unwrap(), "0x8012345678");
    }

    #[test]
    fn requires_whitespace_or_line_start_before_marker() {
        let out = "junkBR_CID: 0x1\n";
        assert!(extract_br_cid(out).is_err());
    }

    #[test]
    fn rejects_zero_matches() {
        assert!(extract_br_cid("no marker here\n").is_err());
    }

    #[test]
    fn rejects_multiple_matches() {
        let out = "BR_CID: 0x1\nBR_CID: 0x2\n";
        assert!(extract_br_cid(out).is_err());
    }

    #[test]
    fn rejects_non_hex_value() {
        assert!(extract_br_cid("BR_CID: not-hex\n").is_err());
        assert!(extract_br_cid("BR_CID: 0x\n").is_err());
    }
}
