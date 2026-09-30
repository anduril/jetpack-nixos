//! `mb2-read-info`: loads the MB2 applet via `jetson-read-info` (which wraps
//! `flash.sh --read-info`), then parses the resulting `cvm.bin`, optional
//! `chip_info.bin_bak`, and `fuse_t<chip>.bin` into a single JSON document.
//!
//! On T194 (Xavier), flash.sh's readfuses path needs a signed BL send that
//! --read-info doesn't do, so we fall back to `jetson-read-fuses`
//! (odmfuse.sh --read-fuses-only) when its path is configured.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::Serialize;
use tempfile::TempDir;
use thiserror::Error;

use crate::chkbdinfo::{self, ChipInfo, CvmEeprom};
use crate::config::Config;
use crate::rcm;
use crate::tool::{run_logged, MAX_TOOL_OUTPUT};
use crate::types::{BootAuth, Chip, Ecid, EcidError, FuseLevel, ToolError};
use crate::usb::{Device, UsbInstance};

const TOOL_TIMEOUT: Duration = Duration::from_secs(100);

#[derive(Debug, Clone, Serialize)]
pub struct Mb2Info {
    pub ecid: Ecid,
    pub cvm_eeprom: CvmEeprom,
    pub chip_info: Option<ChipInfo>, // T194 does not produce chip_info.bin_bak
    pub security: Security,
    pub fuses: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Security {
    pub fuselevel: FuseLevel,
    pub bootauth: BootAuth,
}

#[derive(Debug, Error)]
pub enum Mb2InfoError {
    /// Required tool is missing at configured path.
    #[error("{0} not found at configured path")]
    ToolUnavailable(String),

    #[error(transparent)]
    RcmError(#[from] rcm::RcmError),

    /// `jetson-read-info` failed. ECID was pre-fetched (T234/T264 only),
    /// no mb2 artifacts were produced.
    #[error("jetson-read-info failed")]
    JetsonReadInfoFail(#[source] ToolError),

    #[error(transparent)]
    EcidParse(#[from] EcidError),

    /// `jetson-read-info` succeeded but `cvm.bin` wasn't in its workdir.
    #[error("cvm.bin not produced by jetson-read-info")]
    CvmBinNotFound,

    /// chkbdinfo ran but one or more `cvm.bin` field reads failed.
    #[error("cvm.bin chkbdinfo read failed")]
    CvmBinDecodeFail(#[source] ToolError),

    /// `jetson-read-info` succeeded but `chip_info.bin_bak` wasn't in its workdir (T234/T264 only).
    #[error("chip_info.bin_bak not produced by jetson-read-info")]
    ChipInfoBinNotFound,

    /// chkbdinfo ran but one or more `cvm.bin` field reads failed (T234/264 only).
    #[error("chip_info.bin_bak chkbdinfo read failed")]
    ChipInfoBinDecodeFail(#[source] ToolError),

    /// `jetson-read-fuses` tool failed (T194 only).
    #[error("jetson-read-fuses fallback failed")]
    JetsonReadFusesFail(#[source] ToolError),

    /// T234/T264: `fuse_t<chip>.bin` not produced by jetson-read-info.
    /// T194: `fuse_t<chip>.bin` not produced by jetson-read-fuses.
    #[error("{0} not produced by jetson-read-info/jetson-read-fuses")]
    FuseFileNotFound(String),

    /// Failed to read fuse file contents.
    #[error("fuse file parse failed: {0}")]
    FuseFileParse(String),

    #[error(transparent)]
    Io(#[from] io::Error),
}

pub fn read_info(cfg: &Config, device: &Device) -> Result<Mb2Info, Mb2InfoError> {
    if !cfg.tools.chkbdinfo.is_file() {
        return Err(Mb2InfoError::ToolUnavailable(
            cfg.tools.chkbdinfo.display().to_string(),
        ));
    }
    if device.chip() == Chip::T194 {
        let tool = cfg
            .tools
            .read_fuses
            .as_deref()
            .ok_or(Mb2InfoError::ToolUnavailable("T194 read_fuses".into()))?;
        if !tool.is_file() {
            return Err(Mb2InfoError::ToolUnavailable(tool.display().to_string()));
        }
    }

    let workdir = TempDir::new()?;
    let bl_dir = workdir.path().join("bootloader");
    log::debug!(
        "reading board info for {} using workdir {}",
        device.instance(),
        workdir.path().display()
    );

    // T234/T264 only: tegrarcm_v2 on T194 rejects --new_session, and a plain `--uid`
    // consumes device state so a following --read-info fails to probe.
    let ecid = match device.chip() {
        Chip::T234 | Chip::T264 => Some(
            rcm::read_ecid(
                &cfg.tools.tegrarcm,
                device.instance().as_str(),
                device.chip(),
            )
            .map_err(Mb2InfoError::RcmError)?,
        ),
        Chip::T194 => None,
    };

    let log = run_read_info(&cfg.tools.read_info, workdir.path(), device.instance())
        .map_err(Mb2InfoError::JetsonReadInfoFail)?;

    let ecid = match ecid {
        Some(ecid) => ecid,
        None => scrape_ecid_from_flash_log_t194(&log).map_err(|e| {
            Mb2InfoError::JetsonReadInfoFail(ToolError::BadOutput {
                tool: cfg.tools.read_info.clone(),
                reason: e.to_string(),
                log: log.clone(),
            })
        })?,
    };

    log::debug!("ECID is {ecid}");

    let cvm_bin = bl_dir.join("cvm.bin");
    if !cvm_bin.is_file() {
        return Err(Mb2InfoError::CvmBinNotFound);
    }
    log::debug!("decoding {}", cvm_bin.display());
    let cvm_eeprom = chkbdinfo::read_cvm_eeprom(&cfg.tools.chkbdinfo, &cvm_bin)
        .map_err(Mb2InfoError::CvmBinDecodeFail)?;

    let chip_info = match device.chip() {
        Chip::T234 | Chip::T264 => {
            let chip_info_bin = bl_dir.join("chip_info.bin_bak");
            if !chip_info_bin.is_file() {
                return Err(Mb2InfoError::ChipInfoBinNotFound);
            }
            log::debug!("decoding {}", chip_info_bin.display());
            let chip_info = chkbdinfo::read_chip_info(&cfg.tools.chkbdinfo, &chip_info_bin)
                .map_err(Mb2InfoError::ChipInfoBinDecodeFail)?;
            Some(chip_info)
        }
        Chip::T194 => None,
    };

    let fuse_file = match device.chip() {
        Chip::T234 => bl_dir.join("fuse_t234.bin"),
        Chip::T264 => bl_dir.join("fuse_t264.bin"),
        Chip::T194 => {
            let out = workdir.path().join("fuse_t194.txt");
            let tool = cfg
                .tools
                .read_fuses
                .as_ref()
                .expect("BUG: must check read_fuses earlier");
            run_read_fuses_t194(tool, &out, device.instance())
                .map_err(Mb2InfoError::JetsonReadFusesFail)?;
            out
        }
    };
    if !fuse_file.is_file() {
        return Err(Mb2InfoError::FuseFileNotFound(
            fuse_file.display().to_string(),
        ));
    }
    log::debug!("reading fuses from {}", fuse_file.display());
    let fuse_text =
        fs::read_to_string(&fuse_file).map_err(|e| Mb2InfoError::FuseFileParse(e.to_string()))?;
    let fuses = parse_fuses(&fuse_text)?;
    log::debug!("parsed {} fuses", fuses.len());

    Ok(Mb2Info {
        ecid,
        cvm_eeprom,
        chip_info,
        security: Security {
            fuselevel: ecid.fuselevel(),
            bootauth: ecid.bootauth(),
        },
        fuses,
    })
}

fn run_read_info(
    read_info_bin: &Path,
    workdir: &Path,
    instance: &UsbInstance,
) -> Result<Vec<u8>, ToolError> {
    let mut cmd = Command::new(read_info_bin);
    cmd.env("WORKDIR", workdir)
        .arg("--usb-instance")
        .arg(instance.as_str());
    run_logged(cmd, read_info_bin, TOOL_TIMEOUT, MAX_TOOL_OUTPUT)
}

static T194_ECID_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)(?:^|\s)ECID is 0x([0-9a-fA-F]+)").expect("Bad T194 ECID regex")
});

fn scrape_ecid_from_flash_log_t194(log: &[u8]) -> Result<Ecid, Mb2InfoError> {
    let text = String::from_utf8_lossy(log);
    let ecid = &T194_ECID_REGEX
        .captures(&text)
        .ok_or_else(|| EcidError::ParseError("ECID not found in jetson-read-info output".into()))?
        [1];
    Ecid::from_str_radix(ecid, 16).map_err(Mb2InfoError::EcidParse)
}

fn run_read_fuses_t194(
    path: &Path,
    out_file: &Path,
    instance: &UsbInstance,
) -> Result<(), ToolError> {
    let mut cmd = Command::new(path);
    cmd.arg(out_file).arg(instance.as_str());
    run_logged(cmd, path, TOOL_TIMEOUT, MAX_TOOL_OUTPUT).map(|_| ())
}

/// Parses the full contents of a fuse readout file. Blank lines (after
/// trim-right) are skipped; any non-blank line that isn't a valid
/// `<Name>: <hex>` record is a hard error, because NVIDIA readouts contain
/// no extraneous content and unexpected content signals format drift.
fn parse_fuses(text: &str) -> Result<BTreeMap<String, String>, Mb2InfoError> {
    let mut map = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.is_empty() {
            continue;
        }
        let (name, value) = parse_fuse_line(line)
            .ok_or_else(|| Mb2InfoError::FuseFileParse(format!("malformed fuse line: {line:?}")))?;
        if map.insert(name, value).is_some() {
            return Err(Mb2InfoError::FuseFileParse(format!(
                "duplicate fuse line: {line:?}"
            )));
        }
    }
    Ok(map)
}

static FUSE_LINE_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([A-Za-z][A-Za-z0-9_]*): ([0-9a-fA-F]+)$").expect("Bad fuse line regex")
});

/// Parses a single `<Name>: <hex>` line and returns the fuse name paired
/// with `"0x"` + the hex value. Returns None on any shape mismatch.
fn parse_fuse_line(line: &str) -> Option<(String, String)> {
    let captures = FUSE_LINE_REGEX.captures(line)?;
    Some((captures[1].to_string(), format!("0x{}", &captures[2])))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shared T234 hex for the scrape tests: fuselevel nibble 0x8 (production),
    /// chip 0x23 (T234).
    fn t234_hex() -> &'static str {
        "0x801923"
    }

    #[test]
    fn scrape_ecid_simple() {
        let log = b"junk\nECID is 0x801923\nmore\n";
        let ecid = scrape_ecid_from_flash_log_t194(log).unwrap();
        assert_eq!(ecid, t234_hex().parse::<Ecid>().unwrap());
    }

    #[test]
    fn scrape_ecid_no_match() {
        assert!(scrape_ecid_from_flash_log_t194(b"no ecid here\n").is_err());
    }

    #[test]
    fn scrape_ecid_terminates_at_non_hex() {
        // Scrape stops at the space; leading hex "801923" must still parse.
        let log = b"ECID is 0x801923 beef\n";
        let ecid = scrape_ecid_from_flash_log_t194(log).unwrap();
        assert_eq!(ecid, t234_hex().parse::<Ecid>().unwrap());
    }

    #[test]
    fn scrape_ecid_takes_first_match() {
        // Two markers in the log; the first one wins.
        let log = b"ECID is 0x801923\nECID is 0x801926\n";
        let ecid = scrape_ecid_from_flash_log_t194(log).unwrap();
        assert_eq!(ecid, t234_hex().parse::<Ecid>().unwrap());
    }

    #[test]
    fn parse_fuse_line_valid() {
        assert_eq!(
            parse_fuse_line("BootSecurityInfo: 1a"),
            Some(("BootSecurityInfo".to_string(), "0x1a".to_string())),
        );
    }

    #[test]
    fn parse_fuse_line_rejects_bad_shapes() {
        assert_eq!(parse_fuse_line(""), None);
        assert_eq!(parse_fuse_line("Foo:1a"), None);
        assert_eq!(parse_fuse_line("1Foo: 1a"), None);
        assert_eq!(parse_fuse_line("Foo-Bar: 1a"), None);
        assert_eq!(parse_fuse_line("Foo: not-hex"), None);
        assert_eq!(parse_fuse_line("Foo: "), None);
    }

    #[test]
    fn parse_fuses_valid_multiline() {
        let text = "\
BootSecurityInfo: 1a0
ChipUid: deadbeef
JtagDisable: 0
";
        let m = parse_fuses(text).unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m["BootSecurityInfo"], "0x1a0");
        assert_eq!(m["ChipUid"], "0xdeadbeef");
        assert_eq!(m["JtagDisable"], "0x0");
    }

    #[test]
    fn parse_fuses_allows_blank_lines() {
        let text = "\
BootSecurityInfo: 1a0

JtagDisable: 0

";
        let m = parse_fuses(text).unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m["BootSecurityInfo"], "0x1a0");
        assert_eq!(m["JtagDisable"], "0x0");
    }

    #[test]
    fn parse_fuses_errors_on_malformed_line() {
        let text = "\
BootSecurityInfo: 1a0
# comment is not accepted
JtagDisable: 0
";
        let err = parse_fuses(text).unwrap_err();
        assert!(matches!(err, Mb2InfoError::FuseFileParse(_)));
    }

    #[test]
    fn parse_fuses_errors_on_duplicate_key_same_value() {
        // A well-formed NVIDIA readout emits each fuse exactly once; a repeat
        // signals format drift or a concatenated file.
        let text = "\
BootSecurityInfo: 1a0
JtagDisable: 0
BootSecurityInfo: 1a0
";
        let err = parse_fuses(text).unwrap_err();
        match err {
            Mb2InfoError::FuseFileParse(msg) => assert!(
                msg.contains("duplicate") && msg.contains("BootSecurityInfo"),
                "unexpected error message: {msg}"
            ),
            other => panic!("expected FuseFileParse, got {other:?}"),
        }
    }

    #[test]
    fn parse_fuses_errors_on_duplicate_key_different_value() {
        // Duplicate keys with conflicting values are rejected too.
        let text = "\
BootSecurityInfo: 1a0
BootSecurityInfo: 2b0
";
        let err = parse_fuses(text).unwrap_err();
        match err {
            Mb2InfoError::FuseFileParse(msg) => assert!(
                msg.contains("duplicate") && msg.contains("BootSecurityInfo"),
                "unexpected error message: {msg}"
            ),
            other => panic!("expected FuseFileParse, got {other:?}"),
        }
    }

    #[test]
    fn serialize_json_shape_full() {
        let info = Mb2Info {
            ecid: "0x80122300deadbeef".parse::<Ecid>().unwrap(),
            cvm_eeprom: CvmEeprom {
                part_number: "699-13767-0005-500N.5".to_string(),
                class: "1".to_string(),
                asset_id: String::new(),
                id: "3767".to_string(),
                sku: "0005".to_string(),
                fab: "500".to_string(),
                revision: "N.5".to_string(),
                wifi_mac: Default::default(),
                bt_mac: Default::default(),
                gige_mac: Default::default(),
                version: "2.0".to_string(),
            },
            chip_info: Some(ChipInfo {
                chip_sku: "00:D0:00:00".parse().unwrap(),
                chip_minor_revision: "00:00:00:00".parse().unwrap(),
                bootrom_revision: "00:00:00:00".parse().unwrap(),
                ramcode: "42:00:33:0a".parse().unwrap(),
            }),
            security: Security {
                fuselevel: FuseLevel::Production,
                bootauth: BootAuth::NS,
            },
            fuses: {
                let mut m = BTreeMap::new();
                m.insert("BootSecurityInfo".to_string(), "0x1a0".to_string());
                m
            },
        };
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(v["ecid"], "0x80122300deadbeef0000000000000000");
        assert_eq!(v["cvm_eeprom"]["id"], "3767");
        assert_eq!(v["cvm_eeprom"]["revision"], "N.5");
        assert_eq!(v["chip_info"]["chip_sku"], "00:D0:00:00");
        assert_eq!(v["chip_info"]["ramcode"], "42:00:33:0A");
        assert_eq!(v["security"]["fuselevel"], "production");
        assert_eq!(v["security"]["bootauth"], "NS");
        assert_eq!(v["fuses"]["BootSecurityInfo"], "0x1a0");
    }

    #[test]
    fn serialize_json_shape_chip_null() {
        let info = Mb2Info {
            ecid: "0x00001900deadbeef".parse::<Ecid>().unwrap(),
            cvm_eeprom: CvmEeprom {
                part_number: String::new(),
                class: String::new(),
                asset_id: String::new(),
                id: "0".to_string(),
                sku: "0".to_string(),
                fab: "0".to_string(),
                revision: "0".to_string(),
                wifi_mac: Default::default(),
                bt_mac: Default::default(),
                gige_mac: Default::default(),
                version: String::new(),
            },
            chip_info: None,
            security: Security {
                fuselevel: FuseLevel::NoFuse,
                bootauth: BootAuth::None,
            },
            fuses: BTreeMap::new(),
        };
        let v = serde_json::to_value(&info).unwrap();
        assert!(v["chip_info"].is_null());
        assert!(v["fuses"].as_object().unwrap().is_empty());
    }

    #[test]
    fn read_info_is_told_which_usb_instance_to_use() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let tool = tmp.path().join("read-info");
        fs::write(&tool, "#!/bin/sh\necho \"$@\"\n").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        let instance = UsbInstance::from_sysfs("1", "2.3").unwrap();

        let output = run_read_info(&tool, tmp.path(), &instance).unwrap();

        assert_eq!(String::from_utf8(output).unwrap(), "--usb-instance 1-2.3\n");
    }

    #[test]
    fn read_fuses_is_told_which_usb_instance_to_use() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let tool = tmp.path().join("read-fuses");
        let record = tmp.path().join("args");
        fs::write(
            &tool,
            format!("#!/bin/sh\necho \"$@\" > {}\n", record.display()),
        )
        .unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        let out_file = tmp.path().join("fuses.txt");
        let instance = UsbInstance::from_sysfs("1", "2.3").unwrap();

        run_read_fuses_t194(&tool, &out_file, &instance).unwrap();

        assert_eq!(
            fs::read_to_string(record).unwrap(),
            format!("{} 1-2.3\n", out_file.display())
        );
    }
}
