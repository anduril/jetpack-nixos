//! `chkbdinfo` primitives. Shells out to the NVIDIA chkbdinfo tool once per
//! field on a given binary artifact (cvm.bin or chip_info.bin_bak) and returns
//! a single struct per artifact. Per-field failures are aggregated into
//! `ToolError::Multi`; partial structs are not returned on error.

use std::fmt;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Serialize, Serializer};
use thiserror::Error;

use crate::tool::die_with_parent;
use crate::types::ToolError;

const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Runs `chkbdinfo <flag> <bin>` and returns stdout with trailing whitespace
/// stripped.
///
/// When the tool runs longer than `timeout`, it is killed and
/// `ToolError::TimedOut` is returned with an empty log. Only the tool itself
/// is killed, not the processes that it started.
fn run_flag(
    chkbdinfo: &Path,
    bin: &Path,
    flag: &str,
    timeout: Option<Duration>,
) -> Result<String, ToolError> {
    let timeout = timeout.unwrap_or(Duration::from_secs(5));
    log::trace!(target: "chkbdinfo", "{flag} {}", bin.display());
    let io_err = |source| ToolError::Io {
        tool: chkbdinfo.to_path_buf(),
        source,
    };
    let mut child = die_with_parent(Command::new(chkbdinfo).arg(flag).arg(bin))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(io_err)?;
    let stdout = collect(child.stdout.take());
    let stderr = collect(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(io_err)? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ToolError::TimedOut {
                tool: chkbdinfo.to_path_buf(),
                timeout,
                log: Vec::new(),
            });
        }
        thread::sleep(POLL_INTERVAL);
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    if !status.success() {
        return Err(ToolError::NonZeroExit {
            tool: chkbdinfo.to_path_buf(),
            status,
            log: stderr,
        });
    }
    Ok(String::from_utf8_lossy(&stdout).trim_end().to_string())
}

/// Reads `pipe` to its end on a new thread so a full pipe never blocks the tool.
fn collect(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// Fully-parsed view of a `cvm.bin` artifact as produced by `flash.sh
/// --read-info`. Each field corresponds to one chkbdinfo flag.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CvmEeprom {
    pub part_number: String,
    pub class: String,
    pub asset_id: String,
    pub id: String,
    pub sku: String,
    pub fab: String,
    pub revision: String,
    pub wifi_mac: MacAddress,
    pub bt_mac: MacAddress,
    pub gige_mac: MacAddress,
    pub version: String,
}

/// Parses `N` colon-separated bytes written as exactly two hex digits each.
fn parse_hex_bytes<const N: usize>(s: &str) -> Option<[u8; N]> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != N {
        return None;
    }
    let mut bytes = [0u8; N];
    for (byte, part) in bytes.iter_mut().zip(parts) {
        if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    Some(bytes)
}

/// A 48-bit MAC address as chkbdinfo renders it from `cvm.bin`: six bytes
/// as `HH:HH:HH:HH:HH:HH`. Displays and serializes in that same form, with
/// uppercase hex. All zero is a valid value and means the address was
/// never programmed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MacAddress([u8; 6]);

#[derive(Debug, Error)]
#[error("{0:?} is not six colon-separated hex bytes")]
pub struct MacAddressError(String);

impl From<[u8; 6]> for MacAddress {
    fn from(bytes: [u8; 6]) -> Self {
        MacAddress(bytes)
    }
}

impl From<MacAddress> for [u8; 6] {
    fn from(mac: MacAddress) -> Self {
        mac.0
    }
}

impl FromStr for MacAddress {
    type Err = MacAddressError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_hex_bytes::<6>(s)
            .map(MacAddress)
            .ok_or_else(|| MacAddressError(s.to_string()))
    }
}

impl fmt::Display for MacAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [b0, b1, b2, b3, b4, b5] = self.0;
        write!(f, "{b0:02X}:{b1:02X}:{b2:02X}:{b3:02X}:{b4:02X}:{b5:02X}")
    }
}

impl Serialize for MacAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Runs `chkbdinfo <flag> <bin>` and parses its output as `T`. A failure
/// is pushed to `errors`: a failed run as itself, and unparseable output
/// as `ToolError::BadOutput` naming the flag and carrying the raw output.
fn read_parsed<T>(
    chkbdinfo: &Path,
    bin: &Path,
    flag: &str,
    errors: &mut Vec<ToolError>,
) -> Option<T>
where
    T: FromStr,
    T::Err: fmt::Display,
{
    let output = match run_flag(chkbdinfo, bin, flag, None) {
        Ok(output) => output,
        Err(e) => {
            errors.push(e);
            return None;
        }
    };
    match output.parse::<T>() {
        Ok(value) => Some(value),
        Err(e) => {
            errors.push(ToolError::BadOutput {
                tool: chkbdinfo.to_path_buf(),
                reason: format!("{flag} {}: {e}", bin.display()),
                log: output.into_bytes(),
            });
            None
        }
    }
}

/// A 32-bit value as chkbdinfo renders it from `chip_info.bin_bak`: four
/// bytes, most significant first, as `HH:HH:HH:HH` (e.g. `00:00:00:D5` is
/// `0xd5`). Displays and serializes in that same form, with uppercase hex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipInfoWord(u32);

#[derive(Debug, Error)]
#[error("{0:?} is not four colon-separated hex bytes")]
pub struct ChipInfoWordError(String);

impl From<ChipInfoWord> for u32 {
    fn from(c: ChipInfoWord) -> u32 {
        c.0
    }
}

impl From<u32> for ChipInfoWord {
    fn from(value: u32) -> Self {
        ChipInfoWord(value)
    }
}

impl FromStr for ChipInfoWord {
    type Err = ChipInfoWordError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_hex_bytes::<4>(s)
            .map(|bytes| ChipInfoWord(u32::from_be_bytes(bytes)))
            .ok_or_else(|| ChipInfoWordError(s.to_string()))
    }
}

impl fmt::Display for ChipInfoWord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d] = self.0.to_be_bytes();
        write!(f, "{a:02X}:{b:02X}:{c:02X}:{d:02X}")
    }
}

impl Serialize for ChipInfoWord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Fully-parsed view of a `chip_info.bin_bak` artifact as produced by
/// `flash.sh --read-info`. Xavier does not emit this file. Every field has
/// been validated as a `HH:HH:HH:HH` word, so a `ChipInfo` cannot hold a
/// malformed value.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChipInfo {
    pub chip_sku: ChipInfoWord,
    pub chip_minor_revision: ChipInfoWord,
    pub bootrom_revision: ChipInfoWord,
    pub ramcode: ChipInfoWord,
}

impl ChipInfo {
    /// Returns the ramcode_id: the ramcode modulo 16, as odmfuse.func derives it.
    pub fn ramcode_id(&self) -> u8 {
        (u32::from(self.ramcode) & 0xf) as u8
    }
}

// TODO consider reimplementing chkbdinfo as a struct and deserializer for cvm_bin. See
// edk2-nvidia/Silicon/NVIDIA/Include/Protocol/Eeprom.h for the struct definition. It's a 256-byte
// packed T234_EEPROM_DATA struct with a T264_EEPROM_DATA typedef.
/// Extracts the 11 chkbdinfo fields from a cvm.bin file via subprocess.
/// Attempts every field even after a failure, so the returned
/// `ToolError::Multi` lists every broken flag.
pub fn read_cvm_eeprom(chkbdinfo: &Path, cvm_bin: &Path) -> Result<CvmEeprom, ToolError> {
    let mut errors = Vec::new();
    let eeprom = CvmEeprom {
        part_number: run_flag(chkbdinfo, cvm_bin, "-p", None).unwrap_or_else(|e| {
            errors.push(e);
            String::new()
        }),
        class: run_flag(chkbdinfo, cvm_bin, "-c", None).unwrap_or_else(|e| {
            errors.push(e);
            String::new()
        }),
        asset_id: run_flag(chkbdinfo, cvm_bin, "-a", None).unwrap_or_else(|e| {
            errors.push(e);
            String::new()
        }),
        id: run_flag(chkbdinfo, cvm_bin, "-i", None).unwrap_or_else(|e| {
            errors.push(e);
            String::new()
        }),
        sku: run_flag(chkbdinfo, cvm_bin, "-k", None).unwrap_or_else(|e| {
            errors.push(e);
            String::new()
        }),
        fab: run_flag(chkbdinfo, cvm_bin, "-f", None).unwrap_or_else(|e| {
            errors.push(e);
            String::new()
        }),
        revision: run_flag(chkbdinfo, cvm_bin, "-r", None).unwrap_or_else(|e| {
            errors.push(e);
            String::new()
        }),
        wifi_mac: read_parsed(chkbdinfo, cvm_bin, "-w", &mut errors).unwrap_or_default(),
        bt_mac: read_parsed(chkbdinfo, cvm_bin, "-b", &mut errors).unwrap_or_default(),
        gige_mac: read_parsed(chkbdinfo, cvm_bin, "-g", &mut errors).unwrap_or_default(),
        version: run_flag(chkbdinfo, cvm_bin, "-v", None).unwrap_or_else(|e| {
            errors.push(e);
            String::new()
        }),
    };
    if errors.is_empty() {
        Ok(eeprom)
    } else {
        Err(ToolError::Multi(errors))
    }
}

/// Extracts the 4 chkbdinfo fields from a chip_info.bin_bak file via
/// subprocess. Aggregation semantics match `read_cvm_eeprom`.
///
/// Observed `chip_info.bin_bak` layout (64 bytes) on captured T234 (Orin
/// Nano devkit) and T264 (Thor AGX devkit) samples:
///
/// | offset | type    | field (chkbdinfo flag)        |
/// |--------|---------|-------------------------------|
/// | 0x00   | LE u32  | chip_sku            (-C)      |
/// | 0x2c   | LE u32  | chip_minor_revision (-M)      |
/// | 0x30   | LE u32  | bootrom_revision    (-O)      |
/// | 0x34   | LE u32  | ramcode             (-R)      |
/// | 0x38   | 4 bytes | ASCII "prod" (production mode indicator) |
///
/// chkbdinfo renders each u32 as its big-endian byte sequence joined by
/// `:` (e.g. the u32 `0xd5` is rendered as `"00:00:00:D5"`).
pub fn read_chip_info(chkbdinfo: &Path, chip_info_bin: &Path) -> Result<ChipInfo, ToolError> {
    let mut errors = Vec::new();
    let chip_sku = read_parsed(chkbdinfo, chip_info_bin, "-C", &mut errors);
    let chip_minor_revision = read_parsed(chkbdinfo, chip_info_bin, "-M", &mut errors);
    let bootrom_revision = read_parsed(chkbdinfo, chip_info_bin, "-O", &mut errors);
    let ramcode = read_parsed(chkbdinfo, chip_info_bin, "-R", &mut errors);
    match (chip_sku, chip_minor_revision, bootrom_revision, ramcode) {
        (Some(chip_sku), Some(chip_minor_revision), Some(bootrom_revision), Some(ramcode)) => {
            Ok(ChipInfo {
                chip_sku,
                chip_minor_revision,
                bootrom_revision,
                ramcode,
            })
        }
        _ => Err(ToolError::Multi(errors)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(s: &str) -> ChipInfoWord {
        s.parse().unwrap()
    }

    fn chip_info_with_ramcode(ramcode: &str) -> ChipInfo {
        ChipInfo {
            chip_sku: word("00:00:00:00"),
            chip_minor_revision: word("00:00:00:00"),
            bootrom_revision: word("00:00:00:00"),
            ramcode: word(ramcode),
        }
    }

    fn sh(script: &str, timeout: Option<Duration>) -> Result<String, ToolError> {
        run_flag(Path::new("/bin/sh"), Path::new(script), "-c", timeout)
    }

    #[test]
    fn run_flag_returns_stdout_without_stderr() {
        let out = sh("echo value; echo noise >&2", None).unwrap();
        assert_eq!(out, "value");
    }

    #[test]
    fn run_flag_kills_a_tool_that_outlives_the_timeout() {
        let started = Instant::now();
        let err = sh("exec sleep 30", Some(Duration::from_millis(200))).unwrap_err();
        assert!(matches!(err, ToolError::TimedOut { .. }), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn ramcode_id_last_segment_mod_16() {
        // 0x2a = 42; 42 % 16 = 10.
        assert_eq!(chip_info_with_ramcode("00:00:00:2a").ramcode_id(), 10);
    }

    #[test]
    fn ramcode_id_ignores_the_upper_segments() {
        assert_eq!(chip_info_with_ramcode("42:00:33:0F").ramcode_id(), 15);
        assert_eq!(chip_info_with_ramcode("00:00:00:00").ramcode_id(), 0);
    }

    #[test]
    fn word_parses_orin_sample() {
        assert_eq!(u32::from(word("00:00:00:D5")), 0xd5);
    }

    #[test]
    fn word_parses_all_bytes_in_either_case() {
        assert_eq!(u32::from(word("DE:AD:BE:EF")), 0xdeadbeef);
        assert_eq!(u32::from(word("de:ad:be:ef")), 0xdeadbeef);
    }

    #[test]
    fn word_displays_as_uppercase_colon_separated_bytes() {
        assert_eq!(word("de:ad:00:0f").to_string(), "DE:AD:00:0F");
        assert_eq!(ChipInfoWord::from(0xd5).to_string(), "00:00:00:D5");
    }

    #[test]
    fn word_rejects_wrong_width() {
        assert!("00:00:01".parse::<ChipInfoWord>().is_err());
        assert!("00:00:00:00:00".parse::<ChipInfoWord>().is_err());
        assert!("ff".parse::<ChipInfoWord>().is_err());
    }

    #[test]
    fn word_rejects_non_hex_signs_and_short_segments() {
        assert!("zz:00:00:00".parse::<ChipInfoWord>().is_err());
        assert!("+5:00:00:00".parse::<ChipInfoWord>().is_err());
        assert!("0:00:00:00".parse::<ChipInfoWord>().is_err());
        assert!("".parse::<ChipInfoWord>().is_err());
    }

    fn mac(s: &str) -> MacAddress {
        s.parse().unwrap()
    }

    #[test]
    fn mac_parses_in_either_case() {
        assert_eq!(
            <[u8; 6]>::from(mac("02:00:00:AB:CD:EF")),
            [0x02, 0x00, 0x00, 0xab, 0xcd, 0xef]
        );
        assert_eq!(mac("02:00:00:ab:cd:ef"), mac("02:00:00:AB:CD:EF"));
    }

    #[test]
    fn mac_all_zero_is_valid_and_the_default() {
        assert_eq!(mac("00:00:00:00:00:00"), MacAddress::default());
    }

    #[test]
    fn mac_displays_as_uppercase_colon_separated_bytes() {
        assert_eq!(mac("02:00:00:ab:cd:ef").to_string(), "02:00:00:AB:CD:EF");
        assert_eq!(MacAddress::default().to_string(), "00:00:00:00:00:00");
    }

    #[test]
    fn mac_rejects_wrong_width_non_hex_and_short_segments() {
        for bad in [
            "",
            "3C:6D:66:76:A0",
            "02:00:00:AB:CD:EF:00",
            "3C-6D-66-76-A0-79",
            "ZZ:6D:66:76:A0:79",
            "+C:6D:66:76:A0:79",
            "3:6D:66:76:A0:79",
        ] {
            assert!(
                bad.parse::<MacAddress>().is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn mac_serializes_as_a_string() {
        assert_eq!(
            serde_json::to_value(mac("02:00:00:ab:cd:ef")).unwrap(),
            "02:00:00:AB:CD:EF"
        );
    }

    #[test]
    fn word_serializes_as_a_string() {
        assert_eq!(
            serde_json::to_value(word("00:00:00:D5")).unwrap(),
            "00:00:00:D5"
        );
    }
}
