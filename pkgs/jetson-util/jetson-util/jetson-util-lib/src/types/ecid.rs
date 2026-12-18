//! ECID: a Jetson module's 128-bit Boot-ROM chip identifier.
//!
//! The on-chip ECID is 128 bits wide; tegrarcm and flash.sh print it as
//! an MSB-first hex string, sometimes shorter than 32 hex digits.
//! `Ecid` right-pads such a string with zeros and stores a fixed 16-byte
//! array, so every hex round-trip produces the same 32-char representation.
//!
//! Bit layout (ported from NVIDIA's odmfuse.func:get_fuse_level and
//! flash.sh):
//!
//! | bits    | field                       | byte offset in `Ecid` |
//! |---------|-----------------------------|-----------------------|
//! | 127:124 | fuselevel-signal nibble     | byte 0, upper nibble  |
//! | 123:116 | idval_1                     | byte 0 lower + byte 1 upper |
//! | 115:112 | hwchiprev                   | byte 1, lower nibble  |
//! | 111:104 | chip family (idval_2)       | byte 2                |
//! | 103:0   | per-die uniqueness          | bytes 3..16           |

use std::fmt;
use std::str::FromStr;

use serde::{ser::SerializeStruct, Serialize, Serializer};
use thiserror::Error;

use crate::types::Chip;

/// Errors produced by `Ecid` parse/construction and the chip-specific
/// fuselevel decoders.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum EcidError {
    #[error("ECID parse error: {0}")]
    ParseError(String),

    #[error("unknown chip identifier in ECID: idval_2={0:#04x}")]
    UnknownChip(u8),

    #[error("unknown T234 auth encoding: prod_mode={prod_mode:#x} auth_nibble={auth_nibble:#x}")]
    UnknownT234Auth { prod_mode: u8, auth_nibble: u8 },

    #[error("unknown T264 fuse configuration: {hi:#x}{lo:02x}")]
    UnknownT264Fuse { hi: u8, lo: u8 },
}

/// Jetson 128-bit ECID stored big-endian: `bytes[0]` holds bits 127:120.
/// Canonical hex form is lowercase `0x` + 32 hex chars. Byte storage is
/// private; construct via `FromStr` or `from_bytes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ecid {
    bytes: [u8; 16],
}

impl std::fmt::Display for Ecid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:#034x}")
    }
}

impl std::fmt::LowerHex for Ecid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::LowerHex::fmt(&u128::from_be_bytes(self.bytes), f)
    }
}

impl std::fmt::UpperHex for Ecid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::UpperHex::fmt(&u128::from_be_bytes(self.bytes), f)
    }
}

impl Serialize for Ecid {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl FromStr for Ecid {
    type Err = EcidError;

    /// Accepts `"0x"` + 1-32 hex chars. Shorter strings are right-padded
    /// with zero bytes to 16 bytes, matching tegrarcm's output (which
    /// elides trailing-zero die-uniqueness bytes).
    fn from_str(s: &str) -> Result<Self, EcidError> {
        let hex = s
            .strip_prefix("0x")
            .ok_or_else(|| EcidError::ParseError(format!("expected 0x prefix, got {s:?}")))?;
        Self::from_str_radix(hex, 16)
    }
}

impl std::convert::TryFrom<u128> for Ecid {
    type Error = EcidError;
    fn try_from(value: u128) -> Result<Self, EcidError> {
        Self::try_from_be_bytes(value.to_be_bytes())
    }
}

impl Ecid {
    /// Returns the raw 16-byte big-endian bytes.
    pub fn as_be_bytes(&self) -> &[u8; 16] {
        &self.bytes
    }

    /// Constructs an `Ecid` from its big-endian 16-byte representation.
    ///
    /// Validates the chip-family byte (must be T194/T234/T264) and the
    /// fuselevel + idval_1 combination for T234/T264. T194 accepts any
    /// fuselevel nibble - the `Unknown` fuselevel/bootauth state is a
    /// valid T194 reading, not corrupt data.
    pub fn try_from_be_bytes(bytes: [u8; 16]) -> Result<Self, EcidError> {
        let chip = Chip::try_from(bytes[2]).map_err(|_| EcidError::UnknownChip(bytes[2]))?;
        Self::decode_ecid_bytes_be(chip, &bytes).map(|_| Ecid { bytes })
    }

    /// Parses a hex string with no `0x` prefix. Only radix 16 is accepted;
    /// other radixes return an error.
    ///
    /// Accepts 1-32 hex chars. Shorter strings are right-padded with zero
    /// bytes (matching tegrarcm's trailing-zero elision on short ECIDs).
    /// Leading `+`/`-` is rejected as non-hex.
    pub fn from_str_radix(s: &str, radix: u32) -> Result<Self, EcidError> {
        if radix != 16 {
            return Err(EcidError::ParseError(format!(
                "expected radix 16, got {radix}"
            )));
        }
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(EcidError::ParseError(format!("not a hex string: {s:?}")));
        }
        let padded = format!("{:0<32}", s.to_ascii_lowercase());
        let v = u128::from_str_radix(&padded, radix)
            .map_err(|e| EcidError::ParseError(format!("parse failed: {e:?}: {s:?}")))?;
        Self::try_from_be_bytes(v.to_be_bytes())
    }

    /// Returns the chip family (bits 111:104, idval_2).
    pub fn chip(&self) -> Chip {
        Chip::try_from(self.bytes[2]).unwrap()
    }

    /// Returns the decoded fuselevel.
    pub fn fuselevel(&self) -> FuseLevel {
        Self::decode_ecid_bytes_be(self.chip(), &self.bytes)
            .unwrap()
            .0
    }

    /// Returns the decoded boot-authentication mode.
    pub fn bootauth(&self) -> BootAuth {
        Self::decode_ecid_bytes_be(self.chip(), &self.bytes)
            .unwrap()
            .1
    }

    /// Bits 127:124 - the fuselevel-signal nibble (upper nibble of byte 0).
    fn fuselevel_nibble(bytes: &[u8; 16]) -> u8 {
        bytes[0] >> 4
    }

    /// Bits 123:116 - idval_1. Crosses bytes 0 and 1.
    fn idval_1_byte(bytes: &[u8; 16]) -> u8 {
        ((bytes[0] & 0x0f) << 4) | (bytes[1] >> 4)
    }

    /// Bits 115:112 - hwchiprev.
    fn hwchiprev_nibble(bytes: &[u8; 16]) -> u8 {
        bytes[1] & 0x0f
    }

    /// Returns hwchiprev (bits 115:112), as odmfuse.func:get_fuse_level names it.
    pub fn hwchiprev(&self) -> u8 {
        Self::hwchiprev_nibble(&self.bytes)
    }

    fn decode_ecid_bytes_be(
        chip: Chip,
        bytes: &[u8; 16],
    ) -> Result<(FuseLevel, BootAuth), EcidError> {
        let fuselevel_nibble = Self::fuselevel_nibble(bytes);
        let idval_1_byte = Self::idval_1_byte(bytes);
        match chip {
            Chip::T194 => Ok(Self::decode_t194(fuselevel_nibble)),
            Chip::T234 => Self::decode_t234(fuselevel_nibble, idval_1_byte),
            Chip::T264 => Self::decode_t264(fuselevel_nibble, idval_1_byte),
        }
    }

    fn decode_t194(fuselevel_nibble: u8) -> (FuseLevel, BootAuth) {
        match fuselevel_nibble {
            0x0..=0x2 => (FuseLevel::NoFuse, BootAuth::None),
            0x8 => (FuseLevel::Production, BootAuth::NS),
            0x9 | 0xa => (FuseLevel::Production, BootAuth::PKC),
            0xd | 0xe => (FuseLevel::Production, BootAuth::SBKPKC),
            // T194 allows the Unknown fuselevel/bootauth state as valid.
            _ => (FuseLevel::Unknown, BootAuth::Unknown),
        }
    }

    /// T234 encodes production + auth type in two nibbles:
    ///   prod_mode (bit 3 of the fuselevel nibble): 0 = preprod, 8 = production
    ///   auth_nibble (upper nibble of idval_1):
    ///     0 = NS; 1-5 = PKC (RSA3K/P256/P512/ED25519/XMSS);
    ///     9-d = SBK + PKC with the same key types.
    /// A preprod ECID with a non-zero auth_nibble is an error, as in NVIDIA's get_fuse_level.
    fn decode_t234(
        fuselevel_nibble: u8,
        idval_1_byte: u8,
    ) -> Result<(FuseLevel, BootAuth), EcidError> {
        let prod_mode = fuselevel_nibble & 0x8;
        let auth_nibble = (idval_1_byte >> 4) & 0xf;
        match prod_mode {
            0 if auth_nibble == 0 => Ok((FuseLevel::NoFuse, BootAuth::None)),
            0 => Err(EcidError::UnknownT234Auth {
                prod_mode,
                auth_nibble,
            }),
            0x8 => {
                let bootauth = match auth_nibble {
                    0 => BootAuth::NS,
                    1..=5 => BootAuth::PKC,
                    9..=0xd => BootAuth::SBKPKC,
                    _ => {
                        return Err(EcidError::UnknownT234Auth {
                            prod_mode,
                            auth_nibble,
                        });
                    }
                };
                Ok((FuseLevel::Production, bootauth))
            }
            _ => unreachable!("prod_mode was masked with 0x8"),
        }
    }

    /// T264 (Thor). Mask is 0xe on the fuselevel nibble (keeps ProductionMode,
    /// SecurityMode, OemKeyValid bits of nibble 1); Orin only keeps
    /// ProductionMode via 0x8. SBK bit lives in the upper nibble of the
    /// idval_1.
    fn decode_t264(
        fuselevel_nibble: u8,
        idval_1_byte: u8,
    ) -> Result<(FuseLevel, BootAuth), EcidError> {
        let hi = fuselevel_nibble & 0xe;
        let lo = idval_1_byte & 0xf0;
        let (fuselevel, bootauth) = match (hi, lo) {
            (0x0, 0x00) => (FuseLevel::NoFuse, BootAuth::None),
            (0x8, 0x00) => (FuseLevel::Production, BootAuth::NS),
            (0xa, 0x00) | (0xe, 0x00) => (FuseLevel::Production, BootAuth::PKC),
            (0xa, 0x80) | (0xe, 0x80) => (FuseLevel::Production, BootAuth::SBKPKC),
            _ => return Err(EcidError::UnknownT264Fuse { hi, lo }),
        };
        Ok((fuselevel, bootauth))
    }
}

/// Standardized human-readable output and serialization helper for ECID.
pub struct EcidInfo<'a>(pub &'a Ecid);

impl fmt::Display for EcidInfo<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "ecid: {}", self.0)?;
        writeln!(f, "chipid: {}", self.0.chip())?;
        writeln!(f, "chip_family: {:?}", self.0.chip())?;
        writeln!(f, "hwchiprev: {}", Ecid::hwchiprev_nibble(&self.0.bytes))?;
        writeln!(f, "fuselevel: {}", self.0.fuselevel())?;
        write!(f, "bootauth: {}", self.0.bootauth())
    }
}

impl<'a> Serialize for EcidInfo<'a> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut s = serializer.serialize_struct("EcidInfo", 6)?;
        s.serialize_field("ecid", self.0)?;
        s.serialize_field("chipid", &format!("{}", self.0.chip()))?;
        s.serialize_field("chip_family", &format!("{:?}", self.0.chip()))?;
        s.serialize_field("hwchiprev", &Ecid::hwchiprev_nibble(&self.0.bytes))?;
        s.serialize_field("fuselevel", &self.0.fuselevel())?;
        s.serialize_field("bootauth", &self.0.bootauth())?;
        s.end()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FuseLevel {
    NoFuse,
    Production,
    Unknown,
}

impl FuseLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            FuseLevel::NoFuse => "nofuse",
            FuseLevel::Production => "production",
            FuseLevel::Unknown => "unknown",
        }
    }
}

impl fmt::Display for FuseLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Boot authentication mode. `Unknown` is the Xavier catch-all and serializes as `"unknown"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BootAuth {
    None,
    NS,
    PKC,
    SBKPKC,
    #[serde(rename = "unknown")]
    Unknown,
}

impl BootAuth {
    pub fn as_str(self) -> &'static str {
        match self {
            BootAuth::None => "None",
            BootAuth::NS => "NS",
            BootAuth::PKC => "PKC",
            BootAuth::SBKPKC => "SBKPKC",
            BootAuth::Unknown => "unknown",
        }
    }
}

impl fmt::Display for BootAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(ecid: &str) -> Ecid {
        ecid.parse::<Ecid>().unwrap()
    }

    #[test]
    fn parse_canonical_hex_is_32_chars() {
        let e = "0x80122300deadbeef".parse::<Ecid>().unwrap();
        assert_eq!(e.to_string(), "0x80122300deadbeef0000000000000000");
    }

    #[test]
    fn parse_full_width_round_trips() {
        // 32-char valid T234 ECID: byte 2 = 0x23, prod_mode=8, auth=NS.
        let e = "0x80012300deadbeef0123456789abcdef"
            .parse::<Ecid>()
            .unwrap();
        assert_eq!(e.to_string(), "0x80012300deadbeef0123456789abcdef");
    }

    #[test]
    fn parse_lowercases_input() {
        // bytes[2] == 0x23 (T234) is needed to pass validation.
        let upper = "0x80012300DEADBEEF".parse::<Ecid>().unwrap();
        let lower = "0x80012300deadbeef".parse::<Ecid>().unwrap();
        assert_eq!(upper, lower);
        assert_eq!(upper.to_string(), "0x80012300deadbeef0000000000000000");
    }

    #[test]
    fn parse_rejects_missing_prefix() {
        assert!("1234".parse::<Ecid>().is_err());
    }

    #[test]
    fn parse_rejects_empty() {
        assert!("0x".parse::<Ecid>().is_err());
    }

    #[test]
    fn parse_rejects_oversize() {
        let long = format!("0x{}", "f".repeat(33));
        assert!(long.parse::<Ecid>().is_err());
    }

    #[test]
    fn parse_rejects_non_hex() {
        assert!("0xzz".parse::<Ecid>().is_err());
    }

    #[test]
    fn as_bytes_big_endian_layout() {
        let e = "0x80122300deadbeef".parse::<Ecid>().unwrap();
        let b = e.as_be_bytes();
        assert_eq!(b[0], 0x80);
        assert_eq!(b[1], 0x12);
        assert_eq!(b[2], 0x23); // chip family byte
        assert_eq!(b[3], 0x00);
        // Trailing zeros from right-pad.
        assert_eq!(b[15], 0x00);
    }

    #[test]
    fn field_accessors() {
        let e = "0x80122300deadbeef".parse::<Ecid>().unwrap();
        assert_eq!(Ecid::fuselevel_nibble(&e.bytes), 0x8);
        assert_eq!(Ecid::idval_1_byte(&e.bytes), 0x01);
        assert_eq!(Ecid::hwchiprev_nibble(&e.bytes), 0x2);
        assert_eq!(e.chip() as u8, 0x23);
        assert_eq!(e.chip(), Chip::T234);
    }

    #[test]
    fn from_bytes_round_trip() {
        let bytes = [
            0x80, 0x12, 0x23, 0, 0xde, 0xad, 0xbe, 0xef, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let e = Ecid::try_from_be_bytes(bytes).unwrap();
        assert_eq!(e.as_be_bytes(), &bytes);
        let e2 = e.to_string().parse::<Ecid>().unwrap();
        assert_eq!(e, e2);
    }

    #[test]
    fn rejects_non_hex() {
        assert!("abcd".parse::<Ecid>().is_err());
        assert!("0x".parse::<Ecid>().is_err());
        assert!("0xzz".parse::<Ecid>().is_err());
    }

    #[test]
    fn rejects_unknown_chip() {
        // chip_family_id byte (bytes[2]) == 0xff: not T194/T234/T264.
        assert!("0x0000ff00".parse::<Ecid>().is_err());
    }

    #[test]
    fn orin_nofuse() {
        let e = case("0x00022300deadbeef");
        assert_eq!(e.chip(), Chip::T234);
        assert_eq!(e.chip() as u8, 0x23);
        assert_eq!(format!("{:?}", e.chip()), "Tegra 234 (Orin)");
        assert_eq!(Ecid::idval_1_byte(&e.bytes), 0x00);
        assert_eq!(Ecid::hwchiprev_nibble(&e.bytes), 2);
        assert_eq!(e.fuselevel(), FuseLevel::NoFuse);
        assert_eq!(e.bootauth(), BootAuth::None);
    }

    #[test]
    fn orin_preproduction_rejects_a_non_zero_auth_nibble() {
        for auth_nibble in 1..=0xf {
            let ecid = format!("0x0{auth_nibble:x}022300deadbeef");
            assert!(ecid.parse::<Ecid>().is_err(), "unexpected ok for {ecid}");
        }
    }

    #[test]
    fn orin_production_ns() {
        let e = case("0x80002300deadbeef");
        assert_eq!(e.fuselevel(), FuseLevel::Production);
        assert_eq!(e.bootauth(), BootAuth::NS);
    }

    #[test]
    fn orin_production_pkc_variants() {
        for idval_1_hi in 1..=5 {
            let ecid = format!("0x8{idval_1_hi:x}002300deadbeef");
            let e = case(&ecid);
            assert_eq!(e.bootauth(), BootAuth::PKC, "ecid={ecid}");
        }
    }

    #[test]
    fn orin_production_sbkpkc_variants() {
        for idval_1_hi in 9..=0xd {
            let ecid = format!("0x8{idval_1_hi:x}002300deadbeef");
            let e = case(&ecid);
            assert_eq!(e.bootauth(), BootAuth::SBKPKC, "ecid={ecid}");
        }
    }

    #[test]
    fn orin_production_rejects_reserved_auth_nibbles() {
        for idval_1_hi in [6, 7, 8, 0xe, 0xf] {
            let ecid = format!("0x8{idval_1_hi:x}002300deadbeef");
            assert!(ecid.parse::<Ecid>().is_err(), "unexpected ok for {ecid}");
        }
    }

    #[test]
    fn xavier_nofuse_variants() {
        for first in [0x0u8, 0x1, 0x2] {
            let ecid = format!("0x{first:x}8001900deadbee");
            let e = case(&ecid);
            assert_eq!(e.chip(), Chip::T194);
            assert_eq!(format!("{:?}", e.chip()), "Tegra 194 (Xavier)");
            assert_eq!(e.fuselevel(), FuseLevel::NoFuse);
            assert_eq!(e.bootauth(), BootAuth::None);
        }
    }

    #[test]
    fn xavier_production_variants() {
        let cases = [
            (0x8u8, FuseLevel::Production, BootAuth::NS),
            (0x9, FuseLevel::Production, BootAuth::PKC),
            (0xa, FuseLevel::Production, BootAuth::PKC),
            (0xd, FuseLevel::Production, BootAuth::SBKPKC),
            (0xe, FuseLevel::Production, BootAuth::SBKPKC),
        ];
        for (first, fl, ba) in cases {
            let ecid = format!("0x{first:x}8001900deadbee");
            let e = case(&ecid);
            assert_eq!(e.fuselevel(), fl);
            assert_eq!(e.bootauth(), ba);
        }
    }

    #[test]
    fn xavier_unknown_variants() {
        for first in [3u8, 4, 5, 6, 7, 0xb, 0xc, 0xf] {
            let ecid = format!("0x{first:x}8001900deadbee");
            let e = case(&ecid);
            assert_eq!(e.fuselevel(), FuseLevel::Unknown, "{ecid}");
            assert_eq!(e.bootauth(), BootAuth::Unknown, "{ecid}");
        }
    }

    #[test]
    fn thor_variants() {
        let cases = [
            (0x0u8, 0x0u8, FuseLevel::NoFuse, BootAuth::None),
            (0x8, 0x0, FuseLevel::Production, BootAuth::NS),
            (0xa, 0x0, FuseLevel::Production, BootAuth::PKC),
            (0xe, 0x0, FuseLevel::Production, BootAuth::PKC),
            (0xa, 0x8, FuseLevel::Production, BootAuth::SBKPKC),
            (0xe, 0x8, FuseLevel::Production, BootAuth::SBKPKC),
        ];
        for (first, idval_1_hi, fl, ba) in cases {
            let ecid = format!("0x{first:x}{idval_1_hi:x}002600deadbee");
            let e = case(&ecid);
            assert_eq!(e.chip(), Chip::T264);
            assert_eq!(format!("{:?}", e.chip()), "Tegra 264 (Thor)");
            assert_eq!(e.fuselevel(), fl, "{ecid}");
            assert_eq!(e.bootauth(), ba, "{ecid}");
        }
    }

    #[test]
    fn thor_rejects_unmapped() {
        assert!("0x20002600deadbeef".parse::<Ecid>().is_err());
        assert!("0x81002600deadbeef".parse::<Ecid>().is_err());
    }

    #[test]
    fn ecid_info_json_shape_uses_canonical_hex() {
        let e = case("0x80122300deadbeef");
        let info = EcidInfo(&e);
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["ecid"], "0x80122300deadbeef0000000000000000");
        assert_eq!(json["chipid"], "0x23");
        assert_eq!(json["chip_family"], "Tegra 234 (Orin)");
        assert_eq!(json["hwchiprev"], 2);
        assert_eq!(json["fuselevel"], "production");
        assert_eq!(json["bootauth"], "NS");
    }
}
