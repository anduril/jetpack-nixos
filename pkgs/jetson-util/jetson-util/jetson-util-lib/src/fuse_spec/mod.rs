//! Validation of fuse XML files, with one typed fuse set per chip.
//!
//! A fuse XML file is first deserialized into an `xml::Document` by the
//! caller. `FuseSpec::try_from_document` then builds the chip's fuse set
//! from the document and checks its structure. `FuseSpec::validate` checks
//! the target values against the fuse values read back from the device and
//! returns a `Validated`, which only that method can construct. A caller
//! that takes a `Validated` knows the file was checked against the board.
//!
//! This module has its own XML representation on purpose and shares
//! nothing with `fuse`; the two are to be unified later.
//!
//! Sources of the T194 (Xavier) fuses: the Jetson AGX Xavier Series Fuse
//! Specification (DA-09342-001 v1.2, tables 1 and 5), the names that the
//! R35.6.5 `tegraparser_v2 --chip 0x19` accepts, and which fuses the BSP's
//! fuse readback reports on a Xavier devkit.
//!
//! Sources of the T264 (Thor) fuses: the Thor Series Modules Fuse
//! Specification (DA-12430-001 v1.2, tables 1 and 5), the Thor developer
//! guide's reference fuse configuration file (names and sizes), and which
//! fuses the BSP's fuse readback reports on a Thor devkit.
//!
//! Sources of the T234 fuses: the Orin Fuse Specification (DA-10877-001
//! v1.5, tables 1, 6 and 7, and note 10 on reserved bits), the Orin
//! developer guide's reference fuse configuration file (names and sizes),
//! and which fuses the BSP's fuse readback reports.

use std::collections::BTreeMap;
use std::fmt;

use thiserror::Error;

use crate::types::Chip;

mod common;
mod t194;
mod t234;
mod t264;
mod value;

pub use t194::{T194Readout, T194Spec};
pub use t234::{T234Readout, T234Spec};
pub use t264::{T264Readout, T264Spec};
pub use value::{FuseValue, WidthMismatch};

pub mod xml {
    use serde::Deserialize;

    #[derive(Debug, Deserialize)]
    pub enum MagicId {
        #[serde(rename = "0x45535546")]
        Fuse,
    }

    #[derive(Debug, Deserialize)]
    pub enum Version {
        #[serde(rename = "1.0.0")]
        V1_0_0,
    }

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Document {
        #[serde(rename = "@MagicId")]
        #[allow(dead_code)]
        pub magic_id: MagicId,
        #[serde(rename = "@version")]
        #[allow(dead_code)]
        pub version: Version,
        #[serde(rename = "fuse", default)]
        pub fuses: Vec<FuseEntry>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct FuseEntry {
        #[serde(rename = "@name")]
        pub name: String,
        #[serde(rename = "@size")]
        pub size: u32,
        #[serde(rename = "@value")]
        pub value: String,
    }
}

/// One thing wrong with a fuse XML file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Violation {
    UnknownFuse {
        name: String,
    },
    ReadOnlyFuse {
        name: String,
    },
    DuplicateFuse {
        name: String,
    },
    BadSize {
        name: String,
        declared: u32,
        expected: u32,
    },
    BadValue {
        name: String,
        value: String,
    },
    ValueTooWide {
        name: String,
        value: String,
        needed_bits: u32,
        fuse_bits: u32,
    },
    LockedFuseAfterSecurityMode {
        name: String,
    },
    ConflictingFuses {
        name: String,
        other: String,
    },
    LockedBeforeBurn {
        name: String,
        lock: String,
    },
    AlreadyLocked {
        name: String,
        lock: String,
    },
    MissingFromReadout {
        name: String,
    },
    CannotUnsetBits {
        name: String,
        current: String,
        target: String,
        cleared: String,
    },
    NoOpWrite {
        name: String,
    },
    ReservedBitsChanged {
        name: String,
        current: String,
        target: String,
        changed: String,
    },
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Violation::UnknownFuse { name } => write!(f, "{name}: unknown fuse name"),
            Violation::ReadOnlyFuse { name } => write!(
                f,
                "{name}: fuse cannot be burned and must not appear in the fuse XML"
            ),
            Violation::DuplicateFuse { name } => write!(f, "{name}: listed more than once"),
            Violation::BadSize {
                name,
                declared,
                expected,
            } => write!(f, "{name}: size is {declared} but this fuse is {expected} bytes"),
            Violation::BadValue { name, value } => {
                write!(f, "{name}: value {value:?} is not 0x followed by hex digits")
            }
            Violation::ValueTooWide {
                name,
                value,
                needed_bits,
                fuse_bits,
            } => write!(
                f,
                "{name}: value {value} needs {needed_bits} bit(s) but the fuse only has {fuse_bits}"
            ),
            Violation::LockedFuseAfterSecurityMode { name } => write!(
                f,
                "{name}: must be listed before SecurityMode, which locks the manufacturing fuses"
            ),
            Violation::ConflictingFuses { name, other } => {
                write!(f, "{name}: cannot be burned together with {other}")
            }
            Violation::LockedBeforeBurn { name, lock } => write!(
                f,
                "{name}: must be listed before {lock}, which sets the lock bit of this fuse"
            ),
            Violation::AlreadyLocked { name, lock } => write!(
                f,
                "{name}: cannot be burned because the lock bit of this fuse is already set in {lock} on the device"
            ),
            Violation::MissingFromReadout { name } => {
                write!(f, "{name}: the device's fuse readout has no value for it")
            }
            Violation::CannotUnsetBits {
                name,
                current,
                target,
                cleared,
            } => write!(
                f,
                "{name}: fused bits can't be unset (current={current}, target={target}, bits that would be cleared={cleared})"
            ),
            Violation::NoOpWrite { name } => write!(
                f,
                "{name}: target equals the current value, remove the write because the fuse script fails on it"
            ),
            Violation::ReservedBitsChanged {
                name,
                current,
                target,
                changed,
            } => write!(
                f,
                "{name}: reserved bits must keep their current value (current={current}, target={target}, differing reserved bits={changed})"
            ),
        }
    }
}

#[derive(Debug, Error)]
pub enum FuseSpecError {
    #[error("the fuse spec has {} violation(s)", .0.len())]
    Invalid(Vec<Violation>),

    #[error("the device's fuse readout is invalid: {0}")]
    Readout(String),

    #[error("the fuse spec is for {spec:?} but the fuse readout is from {current:?}")]
    ChipMismatch { spec: Chip, current: Chip },

    #[error("{fuse}: the target and the current value have different widths: {source}")]
    WidthMismatch {
        fuse: &'static str,
        source: WidthMismatch,
    },
}

impl FuseSpecError {
    /// The violations of an invalid fuse XML, empty for every other error.
    pub fn violations(&self) -> &[Violation] {
        match self {
            FuseSpecError::Invalid(violations) => violations,
            _ => &[],
        }
    }
}

/// A fuse XML file whose structure has been checked against its chip's
/// fuses. The fuses keep the XML's order, which is the burn order.
#[derive(Debug)]
pub enum FuseSpec {
    T194(T194Spec),
    T234(T234Spec),
    T264(T264Spec),
}

impl FuseSpec {
    /// Builds and structurally validates the fuse set of `chip` from
    /// `document`. Every violation found is reported, i.e., an early
    /// violation does not short circuit.
    pub fn try_from_document(
        document: xml::Document,
        chip: Chip,
    ) -> Result<FuseSpec, FuseSpecError> {
        match chip {
            Chip::T194 => T194Spec::from_document(&document)
                .map(FuseSpec::T194)
                .map_err(FuseSpecError::Invalid),
            Chip::T234 => T234Spec::from_document(&document)
                .map(FuseSpec::T234)
                .map_err(FuseSpecError::Invalid),
            Chip::T264 => T264Spec::from_document(&document)
                .map(FuseSpec::T264)
                .map_err(FuseSpecError::Invalid),
        }
    }

    pub fn chip(&self) -> Chip {
        match self {
            FuseSpec::T194(_) => Chip::T194,
            FuseSpec::T234(_) => Chip::T234,
            FuseSpec::T264(_) => Chip::T264,
        }
    }

    /// The names and target values of the fuses in burn order.
    pub fn fuses(&self) -> Vec<(&'static str, &FuseValue)> {
        match self {
            FuseSpec::T194(spec) => spec.fuses(),
            FuseSpec::T234(spec) => spec.fuses(),
            FuseSpec::T264(spec) => spec.fuses(),
        }
    }

    /// Checks the target values against the fuse values read from the
    /// device. Fuses without a readback are skipped.
    pub fn validate(self, current: &CurrentFuses) -> Result<Validated, FuseSpecError> {
        match (&self, current) {
            (FuseSpec::T194(spec), CurrentFuses::T194(readout)) => spec.validate(readout)?,
            (FuseSpec::T234(spec), CurrentFuses::T234(readout)) => spec.validate(readout)?,
            (FuseSpec::T264(spec), CurrentFuses::T264(readout)) => spec.validate(readout)?,
            _ => {
                return Err(FuseSpecError::ChipMismatch {
                    spec: self.chip(),
                    current: current.chip(),
                })
            }
        }
        Ok(Validated(self))
    }
}

/// A fuse spec that has been checked against the device's current fuse
/// values. Only `FuseSpec::validate` creates one.
#[derive(Debug)]
pub struct Validated(FuseSpec);

impl Validated {
    pub fn spec(&self) -> &FuseSpec {
        &self.0
    }

    pub fn into_spec(self) -> FuseSpec {
        self.0
    }
}

/// The fuse values read back from a device, for the fuses that have a
/// readback.
#[derive(Debug)]
pub enum CurrentFuses {
    T194(T194Readout),
    T234(T234Readout),
    T264(T264Readout),
}

impl CurrentFuses {
    pub fn from_readout(
        chip: Chip,
        readout: &BTreeMap<String, String>,
    ) -> Result<CurrentFuses, FuseSpecError> {
        match chip {
            Chip::T194 => T194Readout::from_map(readout).map(CurrentFuses::T194),
            Chip::T234 => T234Readout::from_map(readout).map(CurrentFuses::T234),
            Chip::T264 => T264Readout::from_map(readout).map(CurrentFuses::T264),
        }
    }

    pub fn chip(&self) -> Chip {
        match self {
            CurrentFuses::T194(_) => Chip::T194,
            CurrentFuses::T234(_) => Chip::T234,
            CurrentFuses::T264(_) => Chip::T264,
        }
    }

    pub fn len(&self) -> usize {
        match self {
            CurrentFuses::T194(readout) => readout.len(),
            CurrentFuses::T234(readout) => readout.len(),
            CurrentFuses::T264(readout) => readout.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIN_XML: &str = include_str!("../../test-data/fuse-spec/orin-nvidia-doc-rsa3k.xml");
    const ORIN_P521_XML: &str =
        include_str!("../../test-data/fuse-spec/orin-nvidia-doc-p521-sbk-oemk1.xml");

    const XAVIER_XML: &str =
        include_str!("../../test-data/fuse-spec/xavier-nvidia-doc-rsa3k-sbk-kek.xml");

    const THOR_XML: &str = include_str!("../../test-data/fuse-spec/thor-nvidia-doc-p521-sbk.xml");
    const THOR_KDK_XML: &str =
        include_str!("../../test-data/fuse-spec/thor-nvidia-doc-p521-sbk-kdk.xml");

    const PKC: &str = "9f0ebf0aec1e2bb30c0838096a6d9de5fb86b1277f182acf135b081e345970167a88612b916128984564086129900066255a881948ab83bebf78c7d627f8fe84";

    fn document(text: &str) -> xml::Document {
        serde_xml_rs::from_str(text).unwrap()
    }

    fn parse(text: &str, chip: Chip) -> Result<FuseSpec, FuseSpecError> {
        FuseSpec::try_from_document(document(text), chip)
    }

    fn xml(body: &str) -> String {
        format!(r#"<genericfuse MagicId="0x45535546" version="1.0.0">{body}</genericfuse>"#)
    }

    fn fuse(name: &str, size: usize, value: &str) -> String {
        format!(r#"<fuse name="{name}" size="{size}" value="{value}"/>"#)
    }

    fn violations(body: &str) -> Vec<Violation> {
        match parse(&xml(body), Chip::T234) {
            Err(FuseSpecError::Invalid(violations)) => violations,
            other => panic!("expected violations, got {other:?}"),
        }
    }

    /// A readout as the BSP prints it: one `Name: hex` per line.
    fn readout(text: &str) -> BTreeMap<String, String> {
        text.lines()
            .filter_map(|line| line.split_once(": "))
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    fn post_attempt1() -> CurrentFuses {
        let text = format!(
            "PublicKeyHash: {PKC}\nBootSecurityInfo: 000001e0\nArmJtagDisable: 00000000\n\
             SecurityMode: 00000000\nSwReserved: 00000000\nDebugAuthentication: 00000000\n\
             OdmId: 0000000000000000\nOdmInfo: 00000000\nOdmLock: 00000000\n\
             ReservedOdm0: 00000000\nReservedOdm1: 00000000\n"
        );
        CurrentFuses::from_readout(Chip::T234, &readout(&text)).unwrap()
    }

    fn virgin() -> CurrentFuses {
        let text = format!(
            "SecurityMode: 00000000\nPublicKeyHash: {}\nBootSecurityInfo: 000001e0\n",
            "0".repeat(128)
        );
        CurrentFuses::from_readout(Chip::T234, &readout(&text)).unwrap()
    }

    fn without_security_mode() -> CurrentFuses {
        let text = format!(
            "PublicKeyHash: {}\nBootSecurityInfo: 000001e0\n",
            "0".repeat(128)
        );
        CurrentFuses::from_readout(Chip::T234, &readout(&text)).unwrap()
    }

    fn validate(body: &str, current: &CurrentFuses) -> Result<Validated, FuseSpecError> {
        parse(&xml(body), Chip::T234)?.validate(current)
    }

    fn validation_violations(body: &str, current: &CurrentFuses) -> Vec<Violation> {
        match validate(body, current) {
            Err(FuseSpecError::Invalid(violations)) => violations,
            other => panic!("expected violations, got {other:?}"),
        }
    }

    #[test]
    fn parses_the_repository_orin_fuse_xmls() {
        for text in [ORIN_XML, ORIN_P521_XML] {
            let spec = parse(text, Chip::T234).unwrap();
            assert_eq!(spec.chip(), Chip::T234);
            assert!(spec
                .fuses()
                .iter()
                .any(|(name, _)| *name == "BootSecurityInfo"));
        }
    }

    #[test]
    fn parse_keeps_the_xml_order() {
        let body = [
            fuse("OemK2", 32, &format!("0x{}", "ab".repeat(32))),
            fuse("BootSecurityInfo", 4, "0x2a09"),
            fuse("OemK1", 32, &format!("0x{}", "cd".repeat(32))),
        ]
        .concat();
        let spec = parse(&xml(&body), Chip::T234).unwrap();
        let names: Vec<_> = spec.fuses().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, vec!["OemK2", "BootSecurityInfo", "OemK1"]);
    }

    #[test]
    fn malformed_documents_do_not_deserialize() {
        for text in [
            "not xml",
            r#"<genericfuse MagicId="0x54534554" version="1.0.0"></genericfuse>"#,
            r#"<genericfuse MagicId="0x45535546" version="2.0.0"></genericfuse>"#,
            r#"<genericfuse MagicId="0x45535546" version="1.0.0" extra="1"></genericfuse>"#,
            r#"<genericfuse MagicId="0x45535546" version="1.0.0"><fuse name="OdmId" size="8"/></genericfuse>"#,
            r#"<genericfuse MagicId="0x45535546" version="1.0.0"><fuse name="OdmLock" size="four" value="0x1"/></genericfuse>"#,
            r#"<genericfuse MagicId="0x45535546" version="1.0.0"><fuse name="OdmLock" size="-4" value="0x1"/></genericfuse>"#,
        ] {
            assert!(
                serde_xml_rs::from_str::<xml::Document>(text).is_err(),
                "{text}"
            );
        }
    }

    fn xml_root(body: &str) -> String {
        format!(r#"<genericfuse MagicId="0x45535546" version="1.0.0">{body}</genericfuse>"#)
    }

    fn deserialize_error(text: &str) -> String {
        serde_xml_rs::from_str::<xml::Document>(text)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn documents_keep_the_fuse_order_and_skip_comments_and_whitespace() {
        let text = r#"
<!-- leading comment -->
<genericfuse MagicId="0x45535546" version="1.0.0">
    <!-- PublicKeyHash: multi-line
         comment -->
    <fuse name="PublicKeyHash" size="64" value="0x01"/>

    <!-- <fuse name="SecureBootKey" size="32" value="0x02"/> -->
    <fuse name="BootSecurityInfo"  size="4"  value="0x228"/>
</genericfuse>
"#;
        let names: Vec<_> = document(text)
            .fuses
            .into_iter()
            .map(|fuse| fuse.name)
            .collect();
        assert_eq!(names, ["PublicKeyHash", "BootSecurityInfo"]);
        assert!(document(&xml_root("")).fuses.is_empty());
    }

    #[test]
    fn documents_reject_what_the_nvidia_tools_do_not_expect() {
        let fuse = r#"<fuse name="A" size="4" value="0x1"/>"#;
        for (text, message) in [
            (
                format!(r#"<genericfuse MagicId="0x54534554" version="1.0.0">{fuse}</genericfuse>"#),
                "unknown variant",
            ),
            (
                format!(r#"<genericfuse MagicId="0x45535546" version="2.0.0">{fuse}</genericfuse>"#),
                "unknown variant",
            ),
            (
                format!(r#"<genericfuse version="1.0.0">{fuse}</genericfuse>"#),
                "MagicId",
            ),
            (
                format!(r#"<genericfuse MagicId="0x45535546">{fuse}</genericfuse>"#),
                "version",
            ),
            (
                format!(
                    r#"<genericfuse MagicId="0x45535546" version="1.0.0" extra="1">{fuse}</genericfuse>"#
                ),
                "unknown field",
            ),
            (
                xml_root(&format!(r#"{fuse}<rpmb provisioning="0x1" dev_type="0xA"/>"#)),
                "unknown field",
            ),
            (xml_root(&format!("{fuse}<other/>{fuse}")), "unknown field"),
            (xml_root(&format!("<group>{fuse}</group>{fuse}")), "unknown field"),
            (xml_root(r#"<fuse size="4" value="0x1"/>"#), "@name"),
            (xml_root(r#"<fuse name="A" value="0x1"/>"#), "@size"),
            (xml_root(r#"<fuse name="A" size="4"/>"#), "@value"),
            (
                xml_root(r#"<fuse name="A" size="4" value="0x1" extra="1"/>"#),
                "unknown field",
            ),
            (
                xml_root(r#"<fuse name="A" size="4" value="0x1"><x/></fuse>"#),
                "unknown field",
            ),
            (
                xml_root(r#"<fuse name="A" name="B" size="4" value="0x1"/>"#),
                "redefined",
            ),
            (
                r#"<genericfuse MagicId="0x45535546" version="1.0.0"><fuse name="A" size="4" value="0x1"></genericfuse>"#
                    .to_string(),
                "Unexpected closing tag",
            ),
        ] {
            assert!(
                deserialize_error(&text).contains(message),
                "{text} should fail with {message}"
            );
        }
    }

    #[test]
    fn unknown_and_read_only_and_duplicate_fuses_are_violations() {
        let found = violations(
            &[
                fuse("TotallyMadeUpFuseName", 4, "0x1"),
                fuse("Sku", 4, "0xd5"),
                fuse("OdmLock", 4, "0x1"),
                fuse("OdmLock", 4, "0x3"),
            ]
            .concat(),
        );
        assert_eq!(
            found,
            vec![
                Violation::UnknownFuse {
                    name: "TotallyMadeUpFuseName".into()
                },
                Violation::ReadOnlyFuse { name: "Sku".into() },
                Violation::DuplicateFuse {
                    name: "OdmLock".into()
                },
            ]
        );
    }

    #[test]
    fn size_must_match_the_fuse_but_the_value_may_have_fewer_digits() {
        assert!(parse(&xml(&fuse("BootSecurityInfo", 4, "0x2")), Chip::T234).is_ok());
        assert_eq!(
            violations(&fuse("BootSecurityInfo", 8, "0x2")),
            vec![Violation::BadSize {
                name: "BootSecurityInfo".into(),
                declared: 8,
                expected: 4,
            }]
        );
    }

    #[test]
    fn values_must_be_hex_with_a_prefix() {
        for bad in ["2", "0x", "0xzz", "0x 2", "", "-0x2", "0x2g"] {
            assert_eq!(
                violations(&fuse("OdmLock", 4, bad)),
                vec![Violation::BadValue {
                    name: "OdmLock".into(),
                    value: bad.into(),
                }],
                "{bad:?}"
            );
        }
        assert!(parse(&xml(&fuse("OdmLock", 4, "0X5")), Chip::T234).is_ok());
    }

    #[test]
    fn values_must_fit_the_fuse_width_not_just_its_register() {
        assert_eq!(
            violations(&fuse("ArmJtagDisable", 4, "0x3")),
            vec![Violation::ValueTooWide {
                name: "ArmJtagDisable".into(),
                value: "0x3".into(),
                needed_bits: 2,
                fuse_bits: 1,
            }]
        );
        assert!(parse(&xml(&fuse("DebugAuthentication", 4, "0x1f")), Chip::T234).is_ok());
        assert!(violations(&fuse("DebugAuthentication", 4, "0x20")).len() == 1);
        assert!(parse(&xml(&fuse("SwReserved", 4, "0xffffff")), Chip::T234).is_ok());
        assert!(violations(&fuse("SwReserved", 4, "0x1000000")).len() == 1);
    }

    #[test]
    fn manufacturing_fuses_must_come_before_security_mode() {
        let wrong = [
            fuse("SecurityMode", 4, "0x1"),
            fuse("BootSecurityInfo", 4, "0x2a09"),
            fuse("OdmLock", 4, "0x1"),
        ]
        .concat();
        assert_eq!(
            violations(&wrong),
            vec![Violation::LockedFuseAfterSecurityMode {
                name: "BootSecurityInfo".into()
            }]
        );
        let right = [
            fuse("BootSecurityInfo", 4, "0x2a09"),
            fuse("SecurityMode", 4, "0x1"),
            fuse("OdmLock", 4, "0x1"),
        ]
        .concat();
        assert!(parse(&xml(&right), Chip::T234).is_ok());
    }

    #[test]
    fn order_is_checked_even_when_another_value_in_the_file_is_invalid() {
        let found = violations(
            &[
                fuse("SecurityMode", 4, "0x1"),
                fuse("ArmJtagDisable", 4, "0x3"),
            ]
            .concat(),
        );
        assert_eq!(found.len(), 2);
        assert!(found.contains(&Violation::LockedFuseAfterSecurityMode {
            name: "ArmJtagDisable".into()
        }));
    }

    #[test]
    fn every_violation_is_reported_at_once_with_a_readable_message() {
        let found = violations(&[fuse("Nope", 4, "0x1"), fuse("OdmLock", 4, "zz")].concat());
        assert_eq!(found.len(), 2);
        let error = parse(
            &xml(&[fuse("Nope", 4, "0x1"), fuse("OdmLock", 4, "zz")].concat()),
            Chip::T234,
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "the fuse spec has 2 violation(s)");
        assert_eq!(error.violations(), found.as_slice());
        assert_eq!(found[0].to_string(), "Nope: unknown fuse name");
    }

    #[test]
    fn readout_values_parse_with_or_without_a_prefix_and_other_names_are_ignored() {
        let current = CurrentFuses::from_readout(
            Chip::T234,
            &readout("BootSecurityInfo: 0x000001e0\nOdmLock: 3\nSku: 000000d5\nUnheardOf: 1\n"),
        )
        .unwrap();
        assert_eq!(current.len(), 2);
        assert!(!current.is_empty());
    }

    #[test]
    fn a_malformed_or_too_wide_readout_value_is_an_error() {
        for text in [
            "OdmLock: zz\n",
            "ArmJtagDisable: 00000003\n",
            "OdmLock: 10\n",
        ] {
            assert!(
                matches!(
                    CurrentFuses::from_readout(Chip::T234, &readout(text)),
                    Err(FuseSpecError::Readout(_))
                ),
                "{text}"
            );
        }
    }

    const ATTEMPT1_XML: &str = r#"
        <fuse name="PublicKeyHash" size="64" value="0x9f0ebf0aec1e2bb30c0838096a6d9de5fb86b1277f182acf135b081e345970167a88612b916128984564086129900066255a881948ab83bebf78c7d627f8fe84"/>
        <fuse name="SecureBootKey" size="32" value="0x123456789abcdef0fedcba987654321000112233445566778899aabbccddeeff"/>
        <fuse name="OemK1" size="32" value="0xf3bedbff9cea44c05b08124e8242a71ec1871d55ef4841eb4e59a56b5f88fb2b"/>
        <fuse name="BootSecurityInfo" size="4" value="0x209"/>"#;

    #[test]
    fn case_a_attempt_one_target_on_a_board_with_factory_reserved_bits_fails() {
        assert_eq!(
            validation_violations(ATTEMPT1_XML, &post_attempt1()),
            vec![
                Violation::NoOpWrite {
                    name: "PublicKeyHash".into()
                },
                Violation::CannotUnsetBits {
                    name: "BootSecurityInfo".into(),
                    current: "0x1e0".into(),
                    target: "0x209".into(),
                    cleared: "0x1e0".into(),
                },
                Violation::ReservedBitsChanged {
                    name: "BootSecurityInfo".into(),
                    current: "0x1e0".into(),
                    target: "0x209".into(),
                    changed: "0x1e0".into(),
                },
            ]
        );
    }

    #[test]
    fn case_b_target_that_keeps_the_factory_reserved_bits_passes() {
        let validated = validate(&fuse("BootSecurityInfo", 4, "0x3e9"), &post_attempt1()).unwrap();
        assert_eq!(validated.spec().fuses().len(), 1);
    }

    #[test]
    fn case_c_noop_boot_security_info_fails() {
        assert_eq!(
            validation_violations(&fuse("BootSecurityInfo", 4, "0x1e0"), &post_attempt1()),
            vec![Violation::NoOpWrite {
                name: "BootSecurityInfo".into()
            }]
        );
    }

    #[test]
    fn case_d_unknown_fuse_fails() {
        assert_eq!(
            violations(&fuse("TotallyMadeUpFuseName", 4, "0x1")),
            vec![Violation::UnknownFuse {
                name: "TotallyMadeUpFuseName".into()
            }]
        );
    }

    #[test]
    fn case_e_read_only_fuse_fails() {
        assert_eq!(
            violations(&fuse("Sku", 4, "0xd5")),
            vec![Violation::ReadOnlyFuse { name: "Sku".into() }]
        );
    }

    #[test]
    fn opt_emc_disable_is_read_only_on_orin_only() {
        assert_eq!(
            violations(&fuse("OptEmcDisable", 4, "0xc")),
            vec![Violation::ReadOnlyFuse {
                name: "OptEmcDisable".into()
            }]
        );
        assert_eq!(
            thor_violations(&fuse("OptEmcDisable", 4, "0xc")),
            vec![Violation::UnknownFuse {
                name: "OptEmcDisable".into()
            }]
        );
    }

    #[test]
    fn case_f_noop_public_key_hash_fails() {
        assert_eq!(
            validation_violations(
                &fuse("PublicKeyHash", 64, &format!("0x{PKC}")),
                &post_attempt1()
            ),
            vec![Violation::NoOpWrite {
                name: "PublicKeyHash".into()
            }]
        );
    }

    #[test]
    fn case_g_fresh_public_key_hash_on_a_virgin_board_passes() {
        assert!(validate(
            &fuse("PublicKeyHash", 64, &format!("0x{}", "f".repeat(128))),
            &virgin()
        )
        .is_ok());
    }

    #[test]
    fn setting_a_reserved_bit_the_board_does_not_have_fails() {
        let blank = CurrentFuses::from_readout(
            Chip::T234,
            &readout("SecurityMode: 00000000\nBootSecurityInfo: 00000000\nSwReserved: 00000000\n"),
        )
        .unwrap();
        assert_eq!(
            validation_violations(&fuse("BootSecurityInfo", 4, "0x229"), &blank),
            vec![Violation::ReservedBitsChanged {
                name: "BootSecurityInfo".into(),
                current: "0x0".into(),
                target: "0x229".into(),
                changed: "0x20".into(),
            }]
        );
        assert!(validate(&fuse("BootSecurityInfo", 4, "0x2a09"), &blank).is_ok());
        assert_eq!(
            validation_violations(&fuse("SwReserved", 4, "0x40000"), &blank).len(),
            1,
            "bit 18 of SwReserved is reserved"
        );
        assert!(validate(&fuse("SwReserved", 4, "0x80000"), &blank).is_ok());
    }

    #[test]
    fn fuses_without_a_readback_are_not_checked_against_the_device() {
        assert!(validate(
            &fuse("OemK1", 32, &format!("0x{}", "ab".repeat(32))),
            &virgin()
        )
        .is_ok());
    }

    #[test]
    fn a_readable_fuse_missing_from_the_readout_is_a_violation() {
        assert_eq!(
            validation_violations(&fuse("OdmLock", 4, "0x1"), &virgin()),
            vec![Violation::MissingFromReadout {
                name: "OdmLock".into()
            }]
        );
    }

    #[test]
    fn validated_hands_back_the_spec_in_burn_order() {
        let body = [
            fuse("DebugAuthentication", 4, "0x1"),
            fuse("ArmJtagDisable", 4, "0x1"),
        ]
        .concat();
        let current = CurrentFuses::from_readout(
            Chip::T234,
            &readout(
                "SecurityMode: 00000000\nArmJtagDisable: 00000000\nDebugAuthentication: 00000000\n",
            ),
        )
        .unwrap();
        let validated = validate(&body, &current).unwrap();
        let spec = validated.into_spec();
        let names: Vec<_> = spec.fuses().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, vec!["DebugAuthentication", "ArmJtagDisable"]);
    }

    #[test]
    fn a_spec_and_a_readout_must_be_for_the_same_chip() {
        let spec = parse(&xml(""), Chip::T234).unwrap();
        let current = CurrentFuses::from_readout(Chip::T264, &readout("")).unwrap();
        assert!(matches!(
            spec.validate(&current),
            Err(FuseSpecError::ChipMismatch {
                spec: Chip::T234,
                current: Chip::T264
            })
        ));
    }

    const CHIPS_WITH_ODM_LOCK: [Chip; 3] = [Chip::T194, Chip::T234, Chip::T264];

    fn chip_violations(chip: Chip, body: &str) -> Vec<Violation> {
        match parse(&xml(body), chip) {
            Ok(_) => Vec::new(),
            Err(FuseSpecError::Invalid(violations)) => violations,
            Err(other) => panic!("{chip:?}: unexpected error {other:?}"),
        }
    }

    #[test]
    fn a_locked_bank_is_listed_before_the_lock_bit_that_locks_it() {
        for chip in CHIPS_WITH_ODM_LOCK {
            let in_order = [fuse("ReservedOdm0", 4, "0x1"), fuse("OdmLock", 4, "0x1")].concat();
            assert_eq!(chip_violations(chip, &in_order), vec![], "{chip:?}");

            let reversed = [fuse("OdmLock", 4, "0x1"), fuse("ReservedOdm0", 4, "0x1")].concat();
            assert_eq!(
                chip_violations(chip, &reversed),
                vec![Violation::LockedBeforeBurn {
                    name: "ReservedOdm0".into(),
                    lock: "OdmLock".into()
                }],
                "{chip:?}"
            );

            let other_bank = [fuse("OdmLock", 4, "0x2"), fuse("ReservedOdm0", 4, "0x1")].concat();
            assert_eq!(chip_violations(chip, &other_bank), vec![], "{chip:?}");

            let unlockable_bank =
                [fuse("OdmLock", 4, "0xf"), fuse("ReservedOdm4", 4, "0x1")].concat();
            assert_eq!(chip_violations(chip, &unlockable_bank), vec![], "{chip:?}");
        }
    }

    #[test]
    fn a_bank_that_the_device_has_locked_cannot_be_burned() {
        for chip in CHIPS_WITH_ODM_LOCK {
            let current = CurrentFuses::from_readout(
                chip,
                &readout(
                    "OdmLock: 00000001\nReservedOdm0: 00000000\nReservedOdm1: 00000000\n\
                     ReservedOdm4: 00000000\n",
                ),
            )
            .unwrap();
            let burn = |name: &str| match parse(&xml(&fuse(name, 4, "0x1")), chip)
                .unwrap()
                .validate(&current)
            {
                Ok(_) => Vec::new(),
                Err(FuseSpecError::Invalid(violations)) => violations,
                Err(other) => panic!("{chip:?}: unexpected error {other:?}"),
            };
            assert_eq!(
                burn("ReservedOdm0"),
                vec![Violation::AlreadyLocked {
                    name: "ReservedOdm0".into(),
                    lock: "OdmLock".into()
                }],
                "{chip:?}"
            );
            assert_eq!(burn("ReservedOdm1"), vec![], "{chip:?}");
            assert_eq!(burn("ReservedOdm4"), vec![], "{chip:?}");
        }
    }

    #[test]
    fn a_device_with_security_mode_set_cannot_burn_the_fuses_that_it_locks() {
        for (chip, key_hash_size) in [(Chip::T194, 32), (Chip::T234, 64), (Chip::T264, 64)] {
            let burn = |security_mode: &str, name: &str, size: usize| {
                let current = CurrentFuses::from_readout(
                    chip,
                    &readout(&format!(
                        "SecurityMode: {security_mode}\nPublicKeyHash: 00000000\n\
                         OdmLock: 00000000\nReservedOdm0: 00000000\n"
                    )),
                )
                .unwrap();
                match parse(&xml(&fuse(name, size, "0x1")), chip)
                    .unwrap()
                    .validate(&current)
                {
                    Ok(_) => Vec::new(),
                    Err(FuseSpecError::Invalid(violations)) => violations,
                    Err(other) => panic!("{chip:?}: unexpected error {other:?}"),
                }
            };
            assert_eq!(
                burn("00000001", "PublicKeyHash", key_hash_size),
                vec![Violation::AlreadyLocked {
                    name: "PublicKeyHash".into(),
                    lock: "SecurityMode".into()
                }],
                "{chip:?}"
            );
            assert_eq!(burn("00000001", "ReservedOdm0", 4), vec![], "{chip:?}");
            assert_eq!(
                burn("00000000", "PublicKeyHash", key_hash_size),
                vec![],
                "{chip:?}"
            );
        }
    }

    #[test]
    fn a_missing_odm_lock_is_a_violation_when_a_bank_that_it_locks_is_listed() {
        for chip in CHIPS_WITH_ODM_LOCK {
            let without_odm_lock = CurrentFuses::from_readout(
                chip,
                &readout("ReservedOdm0: 00000000\nReservedOdm4: 00000000\n"),
            )
            .unwrap();
            let burn = |name: &str| match parse(&xml(&fuse(name, 4, "0x1")), chip)
                .unwrap()
                .validate(&without_odm_lock)
            {
                Ok(_) => Vec::new(),
                Err(FuseSpecError::Invalid(violations)) => violations,
                Err(other) => panic!("{chip:?}: unexpected error {other:?}"),
            };
            assert_eq!(
                burn("ReservedOdm0"),
                vec![Violation::MissingFromReadout {
                    name: "OdmLock".into()
                }],
                "{chip:?}"
            );
            assert_eq!(burn("ReservedOdm4"), vec![], "{chip:?}");
        }
    }

    #[test]
    fn a_listed_odm_lock_that_the_readout_lacks_is_reported_once() {
        let body = [fuse("ReservedOdm0", 4, "0x1"), fuse("OdmLock", 4, "0x1")].concat();
        let found = validation_violations(&body, &virgin());
        assert_eq!(
            found
                .iter()
                .filter(|violation| **violation
                    == Violation::MissingFromReadout {
                        name: "OdmLock".into()
                    })
                .count(),
            1
        );
    }

    #[test]
    fn a_bank_fuse_missing_from_the_readout_is_a_violation_even_without_odm_lock() {
        assert_eq!(
            validation_violations(&fuse("ReservedOdm0", 4, "0x1"), &virgin()),
            vec![
                Violation::MissingFromReadout {
                    name: "ReservedOdm0".into()
                },
                Violation::MissingFromReadout {
                    name: "OdmLock".into()
                }
            ]
        );
    }

    #[test]
    fn a_missing_security_mode_is_a_violation_when_a_fuse_that_it_locks_is_listed() {
        let found =
            validation_violations(&fuse("PublicKeyHash", 64, "0x1"), &without_security_mode());
        assert!(found.contains(&Violation::MissingFromReadout {
            name: "SecurityMode".into()
        }));
    }

    #[test]
    fn a_missing_security_mode_is_not_a_violation_when_no_fuse_that_it_locks_is_listed() {
        let found =
            validation_violations(&fuse("ReservedOdm0", 4, "0x1"), &without_security_mode());
        assert!(!found.contains(&Violation::MissingFromReadout {
            name: "SecurityMode".into()
        }));
    }

    #[test]
    fn a_listed_security_mode_that_the_readout_lacks_is_reported_once() {
        let body = [
            fuse("PublicKeyHash", 64, "0x1"),
            fuse("SecurityMode", 4, "0x1"),
        ]
        .concat();
        let found = validation_violations(&body, &without_security_mode());
        assert_eq!(
            found
                .iter()
                .filter(|violation| **violation
                    == Violation::MissingFromReadout {
                        name: "SecurityMode".into()
                    })
                .count(),
            1
        );
    }

    fn thor_violations(body: &str) -> Vec<Violation> {
        match parse(&xml(body), Chip::T264) {
            Err(FuseSpecError::Invalid(violations)) => violations,
            other => panic!("expected violations, got {other:?}"),
        }
    }

    fn thor_blank() -> CurrentFuses {
        let text = format!(
            "ArmJtagDisable: 00000000\nBootSecurityInfo: 00000000\nDebugAuthentication: 00000000\n\
             OdmId: 0000000000000000\nOdmInfo: 00000000\nOdmLock: 00000000\n\
             OptInEnable: 00000000\nPublicKeyHash: {}\nReservedOdm0: 00000000\n\
             SecurityMode: 00000000\nSwReserved: 00000000\nSku: 000000a0\nUid: {}\n",
            "0".repeat(128),
            "0".repeat(32)
        );
        CurrentFuses::from_readout(Chip::T264, &readout(&text)).unwrap()
    }

    fn thor_validation(body: &str, current: &CurrentFuses) -> Result<Validated, FuseSpecError> {
        parse(&xml(body), Chip::T264)?.validate(current)
    }

    #[test]
    fn thor_nvidia_documented_fuse_xml_is_valid_for_a_blank_thor() {
        let spec = parse(THOR_XML, Chip::T264).unwrap();
        assert_eq!(spec.chip(), Chip::T264);
        let names: Vec<_> = spec.fuses().into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            names,
            vec![
                "PublicKeyHash",
                "OptInEnable",
                "PscSecureBootKey",
                "OespSecureBootKey",
                "SbSecureBootKey",
                "BootSecurityInfo",
                "SecurityMode"
            ]
        );
        assert!(spec.validate(&thor_blank()).is_ok());
    }

    #[test]
    fn thor_nvidia_documented_kdk_fuse_xml_is_valid_for_a_blank_thor() {
        let spec = parse(THOR_KDK_XML, Chip::T264).unwrap();
        assert_eq!(spec.fuses().len(), 13);
        assert!(spec.validate(&thor_blank()).is_ok());
    }

    #[test]
    fn a_thor_readout_has_the_fuses_a_real_thor_reports_and_ignores_the_rest() {
        assert_eq!(thor_blank().len(), 11);
    }

    #[test]
    fn orin_fuse_xml_names_are_unknown_on_thor_and_the_reverse() {
        let found = match parse(ORIN_P521_XML, Chip::T264) {
            Err(FuseSpecError::Invalid(violations)) => violations,
            other => panic!("expected violations, got {other:?}"),
        };
        assert!(found.contains(&Violation::UnknownFuse {
            name: "OemK1".into()
        }));
        assert!(matches!(
            parse(THOR_XML, Chip::T234),
            Err(FuseSpecError::Invalid(_))
        ));
    }

    #[test]
    fn thor_arm_debug_fuses_are_not_locked_by_security_mode_but_the_key_hash_is() {
        let after_security_mode = [
            fuse("SecurityMode", 4, "0x1"),
            fuse("ArmJtagDisable", 4, "0x1"),
            fuse("DebugAuthentication", 4, "0x1"),
        ]
        .concat();
        assert!(parse(&xml(&after_security_mode), Chip::T264).is_ok());
        assert_eq!(
            thor_violations(
                &[
                    fuse("SecurityMode", 4, "0x1"),
                    fuse("PublicKeyHash", 64, &format!("0x{PKC}")),
                ]
                .concat()
            ),
            vec![Violation::LockedFuseAfterSecurityMode {
                name: "PublicKeyHash".into()
            }]
        );
    }

    #[test]
    fn thor_boot_security_info_reserved_bits_are_checked() {
        assert!(thor_validation(&fuse("BootSecurityInfo", 4, "0x2228"), &thor_blank()).is_ok());
        assert_eq!(
            match thor_validation(&fuse("BootSecurityInfo", 4, "0x2"), &thor_blank()) {
                Err(FuseSpecError::Invalid(violations)) => violations,
                other => panic!("expected violations, got {other:?}"),
            },
            vec![Violation::ReservedBitsChanged {
                name: "BootSecurityInfo".into(),
                current: "0x0".into(),
                target: "0x2".into(),
                changed: "0x2".into(),
            }]
        );
    }

    #[test]
    fn sw_reserved_bit_6_is_defined_on_orin_but_reserved_on_thor() {
        let orin_blank =
            CurrentFuses::from_readout(Chip::T234, &readout("SecurityMode: 0\nSwReserved: 0\n"))
                .unwrap();
        assert!(validate(&fuse("SwReserved", 4, "0x40"), &orin_blank).is_ok());
        let thor =
            CurrentFuses::from_readout(Chip::T264, &readout("SecurityMode: 0\nSwReserved: 0\n"))
                .unwrap();
        assert!(thor_validation(&fuse("SwReserved", 4, "0x40"), &thor).is_err());
        assert!(thor_validation(&fuse("SwReserved", 4, "0x800000"), &thor).is_ok());
    }

    #[test]
    fn thor_fuses_that_are_not_readable_are_not_checked_but_readable_ones_are() {
        assert!(thor_validation(
            &fuse("PscOemKdk1", 32, &format!("0x{}", "ab".repeat(32))),
            &thor_blank()
        )
        .is_ok());
        let found = match thor_validation(&fuse("OptInEnable", 4, "0x0"), &thor_blank()) {
            Err(FuseSpecError::Invalid(violations)) => violations,
            other => panic!("expected violations, got {other:?}"),
        };
        assert_eq!(
            found,
            vec![Violation::NoOpWrite {
                name: "OptInEnable".into()
            }]
        );
    }

    #[test]
    fn thor_shadow_and_tag_fuses_are_not_listed_because_the_device_handles_them() {
        for name in ["SecurityModeShadow", "PscSecureBootKeyTag", "PscOemKdk1Tag"] {
            assert_eq!(
                thor_violations(&fuse(name, 4, "0x1")),
                vec![Violation::UnknownFuse { name: name.into() }],
                "{name}"
            );
        }
    }

    #[test]
    fn thor_field_programmable_revoke_fuses_may_follow_security_mode() {
        let body = [
            fuse("SecurityMode", 4, "0x1"),
            fuse("RevokePk0", 4, "0x1"),
            fuse("RevokePk14", 4, "0x1"),
        ]
        .concat();
        assert!(parse(&xml(&body), Chip::T264).is_ok());
        assert_eq!(thor_violations(&fuse("RevokePk0", 4, "0x2")).len(), 1);
        assert_eq!(thor_violations(&fuse("MphyOdmCalib", 4, "0x10")).len(), 1);
        assert!(parse(&xml(&fuse("MphyOdmCalib", 4, "0xf")), Chip::T264).is_ok());
    }

    #[test]
    fn orin_tag_fuses_are_not_listed_because_the_device_handles_them() {
        for name in ["SecureBootKeyTag", "OemK1Tag", "EndorseKeyTag"] {
            assert_eq!(
                violations(&fuse(name, 4, "0x1")),
                vec![Violation::UnknownFuse { name: name.into() }],
                "{name}"
            );
        }
    }

    fn xavier_violations(body: &str) -> Vec<Violation> {
        match parse(&xml(body), Chip::T194) {
            Err(FuseSpecError::Invalid(violations)) => violations,
            other => panic!("expected violations, got {other:?}"),
        }
    }

    fn xavier_blank() -> CurrentFuses {
        let mut text = format!(
            "PublicKeyHash: {}\nSecureBootKey: {}\nKek0: {}\nKek1: {}\nKek2: {}\nKek256: {}\n\
             BootSecurityInfo: 00000000\nJtagDisable: 00000000\nSecurityMode: 00000000\n\
             SwReserved: 00000000\nDebugAuthentication: 00000000\nOdmId: 0000000000000000\n\
             OdmLock: 00000000\n",
            "0".repeat(64),
            "0".repeat(32),
            "0".repeat(32),
            "0".repeat(32),
            "0".repeat(32),
            "0".repeat(64)
        );
        for bank in 0..12 {
            text.push_str(&format!("ReservedOdm{bank}: 00000000\n"));
        }
        CurrentFuses::from_readout(Chip::T194, &readout(&text)).unwrap()
    }

    fn xavier_validation(body: &str, current: &CurrentFuses) -> Result<Validated, FuseSpecError> {
        parse(&xml(body), Chip::T194)?.validate(current)
    }

    #[test]
    fn xavier_nvidia_documented_fuse_xml_is_valid_for_a_blank_xavier() {
        let spec = parse(XAVIER_XML, Chip::T194).unwrap();
        assert_eq!(spec.chip(), Chip::T194);
        let names: Vec<_> = spec.fuses().into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            names,
            vec![
                "PublicKeyHash",
                "Kek0",
                "Kek1",
                "SecureBootKey",
                "BootSecurityInfo",
                "SecurityMode"
            ]
        );
        assert!(spec.validate(&xavier_blank()).is_ok());
    }

    #[test]
    fn a_xavier_readout_has_the_fuses_a_real_xavier_reports() {
        assert_eq!(xavier_blank().len(), 25);
    }

    #[test]
    fn xavier_names_differ_from_orin_names() {
        let found = xavier_violations(
            &[
                fuse("ArmJtagDisable", 4, "0x1"),
                fuse("EndorseKey", 68, "0x1"),
                fuse("OemK1", 32, "0x1"),
                fuse("ReservedOdm12", 4, "0x1"),
            ]
            .concat(),
        );
        assert_eq!(found.len(), 4);
        assert!(found
            .iter()
            .all(|violation| matches!(violation, Violation::UnknownFuse { .. })));
        assert!(parse(&xml(&fuse("JtagDisable", 4, "0x1")), Chip::T194).is_ok());
        assert!(parse(&xml(&fuse("ReservedOdm11", 4, "0x1")), Chip::T194).is_ok());
    }

    #[test]
    fn xavier_kek256_cannot_be_burned_with_kek0_or_kek1() {
        let kek256 = fuse("Kek256", 32, &format!("0x{}", "cd".repeat(32)));
        let kek16 = |name: &str| fuse(name, 16, &format!("0x{}", "ab".repeat(16)));
        assert_eq!(
            xavier_violations(&[kek256.clone(), kek16("Kek0")].concat()),
            vec![Violation::ConflictingFuses {
                name: "Kek256".into(),
                other: "Kek0".into()
            }]
        );
        assert_eq!(
            xavier_violations(&[kek16("Kek1"), kek256.clone()].concat()),
            vec![Violation::ConflictingFuses {
                name: "Kek256".into(),
                other: "Kek1".into()
            }]
        );
        assert!(parse(&xml(&[kek256, kek16("Kek2")].concat()), Chip::T194).is_ok());
    }

    #[test]
    fn xavier_jtag_and_debug_fuses_are_locked_by_security_mode() {
        assert_eq!(
            xavier_violations(
                &[
                    fuse("SecurityMode", 4, "0x1"),
                    fuse("JtagDisable", 4, "0x1"),
                    fuse("DebugAuthentication", 4, "0x1"),
                    fuse("OdmLock", 4, "0x1"),
                ]
                .concat()
            ),
            vec![
                Violation::LockedFuseAfterSecurityMode {
                    name: "JtagDisable".into()
                },
                Violation::LockedFuseAfterSecurityMode {
                    name: "DebugAuthentication".into()
                },
            ]
        );
    }

    #[test]
    fn xavier_reserved_bits_are_checked() {
        assert!(xavier_validation(&fuse("BootSecurityInfo", 4, "0x8a"), &xavier_blank()).is_ok());
        let changed = |body: &str| match xavier_validation(body, &xavier_blank()) {
            Err(FuseSpecError::Invalid(violations)) => violations,
            other => panic!("expected violations, got {other:?}"),
        };
        assert_eq!(
            changed(&fuse("BootSecurityInfo", 4, "0x10")),
            vec![Violation::ReservedBitsChanged {
                name: "BootSecurityInfo".into(),
                current: "0x0".into(),
                target: "0x10".into(),
                changed: "0x10".into(),
            }]
        );
        assert_eq!(changed(&fuse("SwReserved", 4, "0x40")).len(), 1);
        assert!(xavier_validation(&fuse("SwReserved", 4, "0x800000"), &xavier_blank()).is_ok());
    }

    #[test]
    fn xavier_values_must_fit_the_fuse_width_not_just_its_register() {
        assert_eq!(
            xavier_violations(&fuse("BootSecurityInfo", 4, "0x10000")).len(),
            1
        );
        assert_eq!(
            xavier_violations(&fuse(
                "SecureBootKey",
                16,
                &format!("0x1{}", "0".repeat(32))
            ))
            .len(),
            1
        );
    }

    #[test]
    fn xavier_ecc_fuses_are_not_listed_because_nvidia_software_burns_them() {
        assert_eq!(
            xavier_violations(&fuse("H2", 4, "0x1")),
            vec![Violation::UnknownFuse { name: "H2".into() }]
        );
    }
}
