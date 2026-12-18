//! `board-spec`: thin projection over `mb2::read` that emits a hardware
//! descriptor in one of three formats:
//!
//! - `env`: a sourceable `KEY=value` file consumed by `fskp_fuseburn.py
//!   --board-spec`. All six fields are always present (empty when absent).
//!   `to_env` optionally takes an `Ecid` which is written as a leading
//!   `# ECID: ...` comment for traceability - the comment is ignored by
//!   fskp_fuseburn and is not part of the spec format.
//! - `nix`: an attrset matching `hardware.nvidia-jetpack.firmware.variants[]`.
//!   Empty fields are omitted.
//! - `json`: the same shape as `nix` but as JSON. Empty fields are omitted.
//!
//! Note the key renames between formats: the env file uses `CHIP_SKU` and
//! `RAMCODE_ID`, but the nix/json forms use `chipsku` and `ramcode` (where
//! `ramcode` holds the already-mod-16 ramcode_id).

use std::str::FromStr as _;
use std::string::ToString;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::mb2::Mb2Info;
use crate::types::{Ecid, FuseLevel};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum BoardSpecError {
    #[error("{}", 0)]
    ParseError(String),

    /// One or more fields read from the module (`boardid`, `boardsku`,
    /// `fab` or `chipsku`) contain characters outside `[A-Za-z0-9._:-]`.
    /// The env format is sourced by a shell, so such a spec must never be
    /// emitted as a file. `spec` carries the rejected values for
    /// diagnostics only.
    #[error("invalid board-spec fields (allowed characters are [A-Za-z0-9._:-]): {}", describe_fields(.fields))]
    InvalidFields {
        fields: Vec<(&'static str, String)>,
        spec: Box<BoardSpec>,
    },
}

fn describe_fields(fields: &[(&'static str, String)]) -> String {
    fields
        .iter()
        .map(|(name, value)| format!("{name}={value:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn is_safe_field(value: &str) -> bool {
    value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

#[derive(Copy, Clone, Debug)]
pub struct BoardSpecFuseLevel(pub FuseLevel);

impl BoardSpecFuseLevel {
    pub fn as_str(&self) -> &str {
        match self.0 {
            FuseLevel::Production => "fuselevel_production",
            FuseLevel::NoFuse => "fuselevel_nofuse",
            FuseLevel::Unknown => "fuselevel_unknown",
        }
    }
}

impl std::str::FromStr for BoardSpecFuseLevel {
    type Err = BoardSpecError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(BoardSpecFuseLevel(match s {
            "fuselevel_production" => FuseLevel::Production,
            "fuselevel_nofuse" => FuseLevel::NoFuse,
            "fuselevel_unknown" => FuseLevel::Unknown,
            _ => {
                return Err(BoardSpecError::ParseError(format!(
                    "Invalid BoardSpecFuseLevel: {}",
                    s
                )))
            }
        }))
    }
}

impl std::fmt::Display for BoardSpecFuseLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for BoardSpecFuseLevel {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for BoardSpecFuseLevel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Self::from_str(&s).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BoardSpec {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub boardid: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub boardsku: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fab: String,
    #[serde(rename = "chipsku", skip_serializing_if = "String::is_empty")]
    pub chip_sku: String,
    /// Already prefixed with "fuselevel_" (empty if the source lacked it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuselevel: Option<BoardSpecFuseLevel>,
    /// Decimal 0-15 as a string, or empty when the source lacked it.
    #[serde(rename = "ramcode", skip_serializing_if = "String::is_empty")]
    pub ramcode_id: String,
}

impl BoardSpec {
    /// Builds a spec from the module's EEPROM and chip info. Chips without
    /// `chip_info.bin_bak` (Xavier) get empty `chipsku` and `ramcode`. Any
    /// `boardid`, `boardsku`, `fab` or `chipsku` outside `[A-Za-z0-9._:-]`
    /// is an error because the env format is sourced by a shell. Every
    /// invalid field is reported at once.
    pub fn from_mb2(info: &Mb2Info) -> Result<Self, BoardSpecError> {
        let (chip_sku, ramcode_id) = match &info.chip_info {
            Some(chip_info) => (
                chip_info.chip_sku.to_string(),
                chip_info.ramcode_id().to_string(),
            ),
            None => (String::new(), String::new()),
        };

        let spec = BoardSpec {
            boardid: info.cvm_eeprom.id.clone(),
            boardsku: info.cvm_eeprom.sku.clone(),
            fab: info.cvm_eeprom.fab.clone(),
            chip_sku,
            fuselevel: Some(BoardSpecFuseLevel(info.security.fuselevel)),
            ramcode_id,
        };

        let invalid_fields: Vec<(&'static str, String)> = [
            ("boardid", &spec.boardid),
            ("boardsku", &spec.boardsku),
            ("fab", &spec.fab),
            ("chipsku", &spec.chip_sku),
        ]
        .into_iter()
        .filter(|(_, value)| !is_safe_field(value))
        .map(|(name, value)| (name, value.clone()))
        .collect();
        if invalid_fields.is_empty() {
            Ok(spec)
        } else {
            Err(BoardSpecError::InvalidFields {
                fields: invalid_fields,
                spec: Box::new(spec),
            })
        }
    }
}

/// fskp_fuseburn board-spec. All six KEY=value fields are always
/// present (empty when absent). If `ecid` is provided, a leading
/// `# ECID: ...` comment is written for traceability - this is NOT
/// part of the spec format (fskp_fuseburn ignores comments) and is
/// purely metadata for anyone inspecting the file.
pub struct EnvBoardSpec<'a>(pub &'a BoardSpec, pub Option<Ecid>);

impl std::fmt::Display for EnvBoardSpec<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "# Generated by jetson-util board-spec")?;
        if let Some(ecid) = self.1 {
            writeln!(f, "# ECID: {}", ecid)?;
        }
        writeln!(f, "BOARDID={}", self.0.boardid)?;
        writeln!(f, "BOARDSKU={}", self.0.boardsku)?;
        writeln!(f, "FAB={}", self.0.fab)?;
        writeln!(f, "CHIP_SKU=\"{}\"", self.0.chip_sku)?;
        writeln!(
            f,
            "FUSELEVEL={}",
            self.0
                .fuselevel
                .as_ref()
                .map(BoardSpecFuseLevel::as_str)
                .unwrap_or_default()
        )?;
        writeln!(f, "RAMCODE_ID={}", self.0.ramcode_id)
    }
}

/// Nix attrset matching `firmware.variants[]`. Empty fields are omitted.
pub struct NixBoardSpec<'a>(pub &'a BoardSpec);

impl std::fmt::Display for NixBoardSpec<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let entries = [
            ("boardid", &self.0.boardid),
            ("boardsku", &self.0.boardsku),
            ("fab", &self.0.fab),
            ("chipsku", &self.0.chip_sku),
            (
                "fuselevel",
                &self
                    .0
                    .fuselevel
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
            ),
            ("ramcode", &self.0.ramcode_id),
        ];
        writeln!(f, "{{")?;
        for (k, v) in entries {
            if !v.is_empty() {
                writeln!(f, "  {k} = \"{v}\";")?;
            }
        }
        writeln!(f, "}}")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::chkbdinfo::{ChipInfo, CvmEeprom};
    use crate::mb2::{Mb2Info, Security};
    use crate::types::{BootAuth, Ecid, FuseLevel};

    fn orin_mb2() -> Mb2Info {
        Mb2Info {
            ecid: "0x80122300deadbeef".parse::<Ecid>().unwrap(),
            cvm_eeprom: CvmEeprom {
                part_number: "699-13767-0005-500N.5".into(),
                class: "1".into(),
                asset_id: String::new(),
                id: "3767".into(),
                sku: "0005".into(),
                fab: "500".into(),
                revision: "N.5".into(),
                wifi_mac: Default::default(),
                bt_mac: Default::default(),
                gige_mac: Default::default(),
                version: "2.0".into(),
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
            fuses: BTreeMap::new(),
        }
    }

    fn xavier_mb2_minimal() -> Mb2Info {
        Mb2Info {
            ecid: "0x80121900deadbeef".parse::<Ecid>().unwrap(),
            cvm_eeprom: CvmEeprom {
                part_number: String::new(),
                class: String::new(),
                asset_id: String::new(),
                id: "2888".into(),
                sku: "0001".into(),
                fab: "400".into(),
                revision: "A.0".into(),
                wifi_mac: Default::default(),
                bt_mac: Default::default(),
                gige_mac: Default::default(),
                version: String::new(),
            },
            chip_info: None, // Xavier p2972 omits chip_info.bin_bak
            security: Security {
                fuselevel: FuseLevel::NoFuse,
                bootauth: BootAuth::None,
            },
            fuses: BTreeMap::new(),
        }
    }

    #[test]
    fn from_mb2_orin_full() {
        let mb2_info = orin_mb2();
        let s = BoardSpec::from_mb2(&mb2_info).unwrap();
        assert_eq!(s.boardid, "3767");
        assert_eq!(s.boardsku, "0005");
        assert_eq!(s.fab, "500");
        assert_eq!(s.chip_sku, "00:D0:00:00");
        assert_eq!(s.fuselevel.unwrap().to_string(), "fuselevel_production");
        assert_eq!(s.ramcode_id, "10");
    }

    #[test]
    fn from_mb2_accepts_real_board_values() {
        let mut mb2 = orin_mb2();
        mb2.cvm_eeprom.id = "3834".into();
        mb2.cvm_eeprom.sku = "0008".into();
        mb2.cvm_eeprom.fab = "400".into();
        mb2.chip_info.as_mut().unwrap().chip_sku = "00:00:00:A0".parse().unwrap();
        assert!(BoardSpec::from_mb2(&mb2).is_ok());
    }

    #[test]
    fn from_mb2_rejects_unsafe_characters_and_carries_the_rejected_spec() {
        let mut mb2 = orin_mb2();
        mb2.cvm_eeprom.id = "3767; rm -rf ~".into();
        mb2.cvm_eeprom.fab = "$(id)".into();
        match BoardSpec::from_mb2(&mb2) {
            Err(BoardSpecError::InvalidFields { fields, spec }) => {
                assert_eq!(
                    fields,
                    vec![
                        ("boardid", "3767; rm -rf ~".to_string()),
                        ("fab", "$(id)".to_string())
                    ]
                );
                assert_eq!(spec.boardsku, "0005");
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn from_mb2_rejects_whitespace_quotes_and_control_characters() {
        for bad in ["a b", "a\"b", "a'b", "a\nb", "a\\b", "${x}", "a`b`"] {
            let mut mb2 = orin_mb2();
            mb2.cvm_eeprom.sku = bad.into();
            assert!(
                matches!(
                    BoardSpec::from_mb2(&mb2),
                    Err(BoardSpecError::InvalidFields { .. })
                ),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn invalid_fields_message_names_each_field_with_escaped_value() {
        let mut mb2 = orin_mb2();
        mb2.cvm_eeprom.id = "a\nb".into();
        let message = BoardSpec::from_mb2(&mb2).unwrap_err().to_string();
        assert!(message.contains("boardid=\"a\\nb\""), "{message}");
    }

    #[test]
    fn from_mb2_xavier_chip_null() {
        let s = BoardSpec::from_mb2(&xavier_mb2_minimal()).unwrap();
        assert_eq!(s.chip_sku, "");
        assert_eq!(s.ramcode_id, "");
        assert_eq!(s.fuselevel.unwrap().to_string(), "fuselevel_nofuse");
    }

    #[test]
    fn env_format_includes_all_fields() {
        let mb2 = orin_mb2();
        let s = BoardSpec::from_mb2(&mb2).unwrap();
        let out = EnvBoardSpec(&s, Some(mb2.ecid)).to_string();
        assert_eq!(
            out,
            "# Generated by jetson-util board-spec\n\
             # ECID: 0x80122300deadbeef0000000000000000\n\
             BOARDID=3767\n\
             BOARDSKU=0005\n\
             FAB=500\n\
             CHIP_SKU=\"00:D0:00:00\"\n\
             FUSELEVEL=fuselevel_production\n\
             RAMCODE_ID=10\n"
        );
    }

    #[test]
    fn env_format_without_ecid_omits_comment() {
        let s = BoardSpec::from_mb2(&orin_mb2()).unwrap();
        let out = EnvBoardSpec(&s, None).to_string();
        assert!(out.starts_with("# Generated by jetson-util board-spec\nBOARDID="));
        assert!(!out.contains("ECID"));
    }

    #[test]
    fn env_format_preserves_empty_fields() {
        let s = BoardSpec::from_mb2(&xavier_mb2_minimal()).unwrap();
        let out = EnvBoardSpec(&s, None).to_string();
        assert!(out.contains("BOARDID=2888\n"));
        assert!(out.contains("CHIP_SKU=\"\"\n"));
        assert!(out.contains("RAMCODE_ID=\n"));
        assert!(out.contains("FUSELEVEL=fuselevel_nofuse\n"));
    }

    #[test]
    fn nix_format_omits_empty_fields() {
        let s = BoardSpec::from_mb2(&xavier_mb2_minimal()).unwrap();
        let out = NixBoardSpec(&s).to_string();
        assert_eq!(
            out,
            concat!(
                "{\n",
                "  boardid = \"2888\";\n",
                "  boardsku = \"0001\";\n",
                "  fab = \"400\";\n",
                "  fuselevel = \"fuselevel_nofuse\";\n",
                "}\n",
            )
        );
    }

    #[test]
    fn json_format_omits_empty_fields() {
        let s = BoardSpec::from_mb2(&xavier_mb2_minimal()).unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        let obj = json.as_object().unwrap();
        assert!(obj.contains_key("boardid"));
        assert!(!obj.contains_key("chipsku"));
        assert!(!obj.contains_key("ramcode"));
        assert_eq!(obj["fuselevel"], "fuselevel_nofuse");
    }

    #[test]
    fn json_format_uses_schema_key_names() {
        let s = BoardSpec::from_mb2(&orin_mb2()).unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(json["chipsku"], "00:D0:00:00");
        assert_eq!(json["ramcode"], "10");
        assert_eq!(json["fuselevel"], "fuselevel_production");
    }
}
