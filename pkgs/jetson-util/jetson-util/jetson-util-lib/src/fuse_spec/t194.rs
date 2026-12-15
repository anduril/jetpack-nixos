use std::collections::BTreeMap;

use super::common::{fuse_table, FuseDef, FuseSet, Readout, Spec};
use super::value::FuseValue;
use super::{xml, FuseSpecError, Violation};
use crate::types::Chip;

// UNVERIFIED fuses. `tegraparser_v2 --chip 0x19` accepts each name below and expects a size
// of 4 bytes, but none of them is in the fuse set yet:
//   H2: the spec says NVIDIA software burns it just before SecurityMode (note 5)
//   Flw2: part of the same ECC scheme as H2
//   TestKeyEnable: probably the spec's FUSE_FORCE_DEBUG_WITH_TEST_KEYS, but the name is a guess
// The spec's FUSE_OPT_USB2NVJTAG_DISABLE has no name that the Xavier parser accepts.

/// BootSecurityInfo: [1:0] authentication scheme (SHA2 hash, 2048 or 3072 bit
/// RSA, ECC), [2] secure boot encryption with the SBK, [3] ODM FEK usage
/// enable, [7] ECC curve select. Bits not listed are reserved.
const BOOT_SECURITY_INFO_DEFINED_BITS: &[(u32, u32)] = &[(0, 3), (7, 7)];

/// SwReserved: [2:0] boot device select, [3] boot with the selected device,
/// [5] enable watchdog, [7] RCM SS mode enable, [10] low battery check, [23]
/// disable RCM. Bits not listed are reserved.
const SW_RESERVED_DEFINED_BITS: &[(u32, u32)] = &[(0, 3), (5, 5), (7, 7), (10, 10), (23, 23)];

fuse_table! {
    FuseName, T194Values {
        SecurityMode => FuseDef::new(1).readable(),
        JtagDisable => FuseDef::new(1).locked().readable(),
        DebugAuthentication => FuseDef::new(5).locked().readable(),
        SecureBootKey => FuseDef::new(128).locked().readable(),
        PublicKeyHash => FuseDef::new(256).locked().readable(),
        EndorsementKey => FuseDef::new(256).locked(),
        SwReserved => FuseDef::new(24).locked().defined(SW_RESERVED_DEFINED_BITS).readable(),
        BootDevInfo => FuseDef::new(24).locked(),
        BootSecurityInfo => FuseDef::new(16).locked().defined(BOOT_SECURITY_INFO_DEFINED_BITS).readable(),
        SecureProvisionInfo => FuseDef::new(2).locked(),
        CcplexDfdAccessDisable => FuseDef::new(1).locked(),
        Kek0 => FuseDef::new(128).locked().readable(),
        Kek1 => FuseDef::new(128).locked().readable(),
        Kek2 => FuseDef::new(128).locked().readable(),
        Kek256 => FuseDef::new(256).locked().readable(),
        OdmInfo => FuseDef::new(16).locked(),
        OdmId => FuseDef::new(64).locked().readable(),
        ReservedOdm0 => FuseDef::new(32).readable(),
        ReservedOdm1 => FuseDef::new(32).readable(),
        ReservedOdm2 => FuseDef::new(32).readable(),
        ReservedOdm3 => FuseDef::new(32).readable(),
        ReservedOdm4 => FuseDef::new(32).readable(),
        ReservedOdm5 => FuseDef::new(32).readable(),
        ReservedOdm6 => FuseDef::new(32).readable(),
        ReservedOdm7 => FuseDef::new(32).readable(),
        ReservedOdm8 => FuseDef::new(32).readable(),
        ReservedOdm9 => FuseDef::new(32).readable(),
        ReservedOdm10 => FuseDef::new(32).readable(),
        ReservedOdm11 => FuseDef::new(32).readable(),
        OdmLock => FuseDef::new(4).readable(),
    }
}

impl FuseSet for T194Values {
    type Name = FuseName;

    const CHIP: Chip = Chip::T194;

    const ALL: &'static [FuseName] = &FuseName::ALL;

    const READ_ONLY_NAMES: &'static [&'static str] = &["Sku", "Uid"];

    const CONFLICTS: &'static [(FuseName, FuseName)] = &[
        (FuseName::Kek256, FuseName::Kek0),
        (FuseName::Kek256, FuseName::Kek1),
    ];

    const ODM_LOCK: Option<(FuseName, &'static [FuseName])> = Some((
        FuseName::OdmLock,
        &[
            FuseName::ReservedOdm0,
            FuseName::ReservedOdm1,
            FuseName::ReservedOdm2,
            FuseName::ReservedOdm3,
        ],
    ));

    const SECURITY_MODE: FuseName = FuseName::SecurityMode;

    fn def(name: FuseName) -> FuseDef {
        name.def()
    }

    fn slots(&self) -> &[Option<FuseValue>] {
        &self.slots
    }

    fn slots_mut(&mut self) -> &mut [Option<FuseValue>] {
        &mut self.slots
    }
}

/// A T194 fuse XML whose structure has been checked. The values and the
/// burn order cannot change after construction.
#[derive(Debug)]
pub struct T194Spec(Spec<T194Values>);

impl T194Spec {
    pub(super) fn from_document(document: &xml::Document) -> Result<T194Spec, Vec<Violation>> {
        Spec::from_document(document).map(T194Spec)
    }

    pub(super) fn fuses(&self) -> Vec<(&'static str, &FuseValue)> {
        self.0.fuses().collect()
    }

    pub(super) fn validate(&self, current: &T194Readout) -> Result<(), FuseSpecError> {
        self.0.validate(&current.0)
    }
}

/// The T194 fuse values read back from a device.
#[derive(Debug)]
pub struct T194Readout(Readout<T194Values>);

impl T194Readout {
    pub(super) fn from_map(
        readout: &BTreeMap<String, String>,
    ) -> Result<T194Readout, FuseSpecError> {
        Readout::from_map(readout).map(T194Readout)
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::super::value::MAX_BITS;
    use super::*;

    fn def_of(name: &str) -> FuseDef {
        T194Values::name_from_xml(name).unwrap().def()
    }

    fn value(text: &str, bits: u32) -> FuseValue {
        FuseValue::parse(text, bits, true).ok().unwrap()
    }

    #[test]
    fn read_only_names_are_not_burnable_fuses() {
        for name in T194Values::READ_ONLY_NAMES {
            assert!(T194Values::name_from_xml(name).is_none(), "{name}");
        }
    }

    #[test]
    fn every_fuse_fits_a_fuse_value_and_has_a_slot() {
        let mut values = T194Values::default();
        for name in FuseName::ALL {
            let def = name.def();
            assert!(def.bits <= MAX_BITS, "{}", def.name);
            def.reserved_bits();
            assert!(values.get(name).is_none());
            *values.slot_mut(name) = Some(FuseValue::zero(def.bits));
            assert_eq!(values.get(name).unwrap().bits(), def.bits);
        }
        assert_eq!(values.len(), FuseName::ALL.len());
    }

    #[test]
    fn sizes_match_the_nvidia_reference_fuse_configuration() {
        let reference = [
            ("SecureBootKey", 16),
            ("PublicKeyHash", 32),
            ("EndorsementKey", 32),
            ("Kek0", 16),
            ("Kek1", 16),
            ("Kek2", 16),
            ("Kek256", 32),
            ("BootSecurityInfo", 4),
            ("SecurityMode", 4),
            ("OdmId", 8),
            ("OdmInfo", 4),
            ("OdmLock", 4),
            ("ReservedOdm0", 4),
            ("ReservedOdm11", 4),
            ("SwReserved", 4),
            ("JtagDisable", 4),
            ("DebugAuthentication", 4),
        ];
        for (name, size) in reference {
            assert_eq!(def_of(name).size_bytes(), size, "{name}");
        }
    }

    #[test]
    fn readable_fuses_are_the_ones_a_real_readout_reports() {
        let values = T194Values::default();
        let readable: HashSet<&str> = FuseName::ALL
            .into_iter()
            .filter(|name| values.readable_slot(*name).is_some())
            .map(|name| name.def().name)
            .collect();
        let reported = [
            "BootSecurityInfo",
            "DebugAuthentication",
            "JtagDisable",
            "Kek0",
            "Kek1",
            "Kek2",
            "Kek256",
            "OdmId",
            "OdmLock",
            "PublicKeyHash",
            "SecureBootKey",
            "SecurityMode",
            "SwReserved",
            "ReservedOdm0",
            "ReservedOdm1",
            "ReservedOdm2",
            "ReservedOdm3",
            "ReservedOdm4",
            "ReservedOdm5",
            "ReservedOdm6",
            "ReservedOdm7",
            "ReservedOdm8",
            "ReservedOdm9",
            "ReservedOdm10",
            "ReservedOdm11",
        ];
        assert_eq!(readable, reported.into_iter().collect::<HashSet<_>>());
    }

    #[test]
    fn a_readout_fills_exactly_the_readable_fuses() {
        let everything: BTreeMap<String, String> = FuseName::ALL
            .into_iter()
            .map(|name| (name.def().name.to_string(), "0".to_string()))
            .collect();
        let readout = Readout::<T194Values>::from_map(&everything).unwrap();
        for name in FuseName::ALL {
            assert_eq!(
                readout.values().get(name).is_some(),
                readout.values().readable_slot(name).is_some(),
                "{name:?}"
            );
        }
        assert_eq!(readout.len(), 25);
    }

    #[test]
    fn defined_bits_fit_in_the_fuse() {
        for name in FuseName::ALL {
            let def = name.def();
            for &(low, high) in def.defined_bits.unwrap_or(&[]) {
                assert!(low <= high && high < def.bits, "{} {low}..{high}", def.name);
            }
        }
    }

    #[test]
    fn reserved_bits_are_the_bits_outside_the_defined_ones() {
        assert_eq!(
            def_of("BootSecurityInfo").reserved_bits().unwrap(),
            value("0xff70", 16)
        );
        assert_eq!(
            def_of("SwReserved").reserved_bits().unwrap(),
            value("0x7ffb50", 24)
        );
        assert!(def_of("OdmLock").reserved_bits().is_none());
    }

    #[test]
    fn only_manufacturing_fuses_are_locked_by_security_mode() {
        assert!(def_of("PublicKeyHash").locked_by_security_mode);
        assert!(def_of("JtagDisable").locked_by_security_mode);
        assert!(def_of("DebugAuthentication").locked_by_security_mode);
        assert!(def_of("Kek256").locked_by_security_mode);
        assert!(def_of("OdmId").locked_by_security_mode);
        assert!(!def_of("SecurityMode").locked_by_security_mode);
        assert!(!def_of("ReservedOdm0").locked_by_security_mode);
        assert!(!def_of("ReservedOdm11").locked_by_security_mode);
        assert!(!def_of("OdmLock").locked_by_security_mode);
    }
}
