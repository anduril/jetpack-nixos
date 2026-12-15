use std::collections::BTreeMap;

use super::common::{fuse_table, FuseDef, FuseSet, Readout, Spec};
use super::value::FuseValue;
use super::{xml, FuseSpecError, Violation};
use crate::types::Chip;

/// BootSecurityInfo: [2:0] authentication scheme, [3] SBK enable, [9] ODM
/// key valid, [11] OEM DICE1 enable, [13] FMC DICE enable. Bits [8:4] are
/// reserved and "may not be logic 0 by default"; bits not listed are
/// reserved too.
const BOOT_SECURITY_INFO_DEFINED_BITS: &[(u32, u32)] = &[(0, 3), (9, 9), (11, 11), (13, 13)];

/// SwReserved: [1:0] boot device select, [3] skip device selection straps,
/// [6] 3-button RCM, [7] RCM SS mode, [10] low battery check, [19] SPI boot
/// disable, [22] disable SC7-exit boot, [23] disable RCM. Bits not listed are
/// reserved.
const SW_RESERVED_DEFINED_BITS: &[(u32, u32)] =
    &[(0, 1), (3, 3), (6, 7), (10, 10), (19, 19), (22, 23)];

fuse_table! {
    FuseName, T234Values {
        SecurityMode => FuseDef::new(1).readable(),
        ArmJtagDisable => FuseDef::new(1).locked().readable(),
        DebugAuthentication => FuseDef::new(5).locked().readable(),
        SecureBootKey => FuseDef::new(256).locked(),
        FkddSk => FuseDef::new(256).locked(),
        FkddAk => FuseDef::new(256).locked(),
        OemFuseIv => FuseDef::new(96).locked(),
        PublicKeyHash => FuseDef::new(512).locked().readable(),
        PkcPubkeyHash1 => FuseDef::new(512).locked().readable(),
        PkcPubkeyHash2 => FuseDef::new(512).locked().readable(),
        EndorseKey => FuseDef::new(521).locked(),
        Kdk0 => FuseDef::new(256).locked(),
        OemK1 => FuseDef::new(256).locked(),
        OemK2 => FuseDef::new(256).locked(),
        PscOdmStatic => FuseDef::new(32).locked(),
        SwReserved => FuseDef::new(24).locked().defined(SW_RESERVED_DEFINED_BITS).readable(),
        BootDevInfo => FuseDef::new(24).locked(),
        BootSecurityInfo => FuseDef::new(32).locked().defined(BOOT_SECURITY_INFO_DEFINED_BITS).readable(),
        CcplexDfdAccessDisable => FuseDef::new(1).locked(),
        IntegrityCheckEnable => FuseDef::new(1).locked(),
        OdmInfo => FuseDef::new(16).locked().readable(),
        OdmId => FuseDef::new(64).locked().readable(),
        Flw2 => FuseDef::new(1).locked(),
        OptInEnable => FuseDef::new(1).locked(),
        ZeroizeDis => FuseDef::new(1).locked(),
        ReservedOdm0 => FuseDef::new(32).readable(),
        ReservedOdm1 => FuseDef::new(32).readable(),
        ReservedOdm2 => FuseDef::new(32).readable(),
        ReservedOdm3 => FuseDef::new(32).readable(),
        ReservedOdm4 => FuseDef::new(32).readable(),
        ReservedOdm5 => FuseDef::new(32).readable(),
        ReservedOdm6 => FuseDef::new(32).readable(),
        ReservedOdm7 => FuseDef::new(32).readable(),
        OdmLock => FuseDef::new(4).readable(),
        SysFwRatchet0 => FuseDef::new(32),
        SysFwRatchet1 => FuseDef::new(32),
        SysFwRatchet2 => FuseDef::new(32),
        SysFwRatchet3 => FuseDef::new(32),
        BctFieldRatchet => FuseDef::new(16),
        NvJtagProtectionEnable => FuseDef::new(1),
        RevokePkH0 => FuseDef::new(1),
        RevokePkH1 => FuseDef::new(1),
        CcplexUcodeFieldRatchet => FuseDef::new(32),
        Mb1FieldRatchet => FuseDef::new(32),
    }
}

impl FuseSet for T234Values {
    type Name = FuseName;

    const CHIP: Chip = Chip::T234;

    const ALL: &'static [FuseName] = &FuseName::ALL;

    const READ_ONLY_NAMES: &'static [&'static str] = &["Sku", "Uid", "OptEmcDisable"];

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

/// A T234 fuse XML whose structure has been checked. The values and the
/// burn order cannot change after construction.
#[derive(Debug)]
pub struct T234Spec(Spec<T234Values>);

impl T234Spec {
    pub(super) fn from_document(document: &xml::Document) -> Result<T234Spec, Vec<Violation>> {
        Spec::from_document(document).map(T234Spec)
    }

    pub(super) fn fuses(&self) -> Vec<(&'static str, &FuseValue)> {
        self.0.fuses().collect()
    }

    pub(super) fn validate(&self, current: &T234Readout) -> Result<(), FuseSpecError> {
        self.0.validate(&current.0)
    }
}

/// The T234 fuse values read back from a device.
#[derive(Debug)]
pub struct T234Readout(Readout<T234Values>);

impl T234Readout {
    pub(super) fn from_map(
        readout: &BTreeMap<String, String>,
    ) -> Result<T234Readout, FuseSpecError> {
        Readout::from_map(readout).map(T234Readout)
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
        T234Values::name_from_xml(name).unwrap().def()
    }

    fn value(text: &str, bits: u32) -> FuseValue {
        FuseValue::parse(text, bits, true).ok().unwrap()
    }

    #[test]
    fn read_only_names_are_not_burnable_fuses() {
        for name in T234Values::READ_ONLY_NAMES {
            assert!(T234Values::name_from_xml(name).is_none(), "{name}");
        }
    }

    #[test]
    fn every_fuse_fits_a_fuse_value_and_has_a_slot() {
        let mut values = T234Values::default();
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
            ("OdmId", 8),
            ("OdmInfo", 4),
            ("ArmJtagDisable", 4),
            ("DebugAuthentication", 4),
            ("CcplexDfdAccessDisable", 4),
            ("ReservedOdm0", 4),
            ("ReservedOdm7", 4),
            ("OdmLock", 4),
            ("OptInEnable", 4),
            ("SwReserved", 4),
            ("BootDevInfo", 4),
            ("ZeroizeDis", 4),
            ("PublicKeyHash", 64),
            ("PkcPubkeyHash1", 64),
            ("PkcPubkeyHash2", 64),
            ("EndorseKey", 68),
            ("SecureBootKey", 32),
            ("Kdk0", 32),
            ("PscOdmStatic", 4),
            ("OemK1", 32),
            ("OemK2", 32),
            ("BootSecurityInfo", 4),
            ("SecurityMode", 4),
        ];
        for (name, size) in reference {
            assert_eq!(def_of(name).size_bytes(), size, "{name}");
        }
    }

    #[test]
    fn readable_fuses_are_the_ones_a_real_readout_reports() {
        let values = T234Values::default();
        let readable: HashSet<&str> = FuseName::ALL
            .into_iter()
            .filter(|name| values.readable_slot(*name).is_some())
            .map(|name| name.def().name)
            .collect();
        let reported = [
            "PublicKeyHash",
            "PkcPubkeyHash1",
            "PkcPubkeyHash2",
            "BootSecurityInfo",
            "ArmJtagDisable",
            "SecurityMode",
            "SwReserved",
            "DebugAuthentication",
            "OdmInfo",
            "OdmId",
            "OdmLock",
            "ReservedOdm0",
            "ReservedOdm1",
            "ReservedOdm2",
            "ReservedOdm3",
            "ReservedOdm4",
            "ReservedOdm5",
            "ReservedOdm6",
            "ReservedOdm7",
        ];
        assert_eq!(readable, reported.into_iter().collect::<HashSet<_>>());
    }

    #[test]
    fn a_readout_fills_exactly_the_readable_fuses() {
        let everything: BTreeMap<String, String> = FuseName::ALL
            .into_iter()
            .map(|name| (name.def().name.to_string(), "0".to_string()))
            .collect();
        let readout = Readout::<T234Values>::from_map(&everything).unwrap();
        for name in FuseName::ALL {
            assert_eq!(
                readout.values().get(name).is_some(),
                readout.values().readable_slot(name).is_some(),
                "{name:?}"
            );
        }
        assert_eq!(readout.len(), 19);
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
            value("0xffffd5f0", 32)
        );
        assert_eq!(
            def_of("SwReserved").reserved_bits().unwrap(),
            value("0x37fb34", 24)
        );
        assert!(def_of("OdmLock").reserved_bits().is_none());
    }

    #[test]
    fn only_manufacturing_fuses_are_locked_by_security_mode() {
        assert!(def_of("PublicKeyHash").locked_by_security_mode);
        assert!(def_of("ZeroizeDis").locked_by_security_mode);
        assert!(!def_of("SecurityMode").locked_by_security_mode);
        assert!(!def_of("ReservedOdm0").locked_by_security_mode);
        assert!(!def_of("Mb1FieldRatchet").locked_by_security_mode);
    }
}
