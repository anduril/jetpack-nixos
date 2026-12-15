use std::collections::BTreeMap;

use super::common::{fuse_table, FuseDef, FuseSet, Readout, Spec};
use super::value::FuseValue;
use super::{xml, FuseSpecError, Violation};
use crate::types::Chip;

// UNVERIFIED fuses. `tegraparser_v2 --chip 0x26` accepts each name below and expects a size
// of 4 bytes, but the bit width, the lock behavior or what the fuse is has not been checked
// against the fuse specification or a device, so none of them is in the fuse set yet:
//   Ratchets (the spec has SYSTEM_FW_FIELD_RATCHET0-3 at 32 bits and one 16-bit BCT ratchet,
//   which do not map one to one onto these names): PscFwFieldRatchet, OespFwFieldRatchet,
//   SbFwFieldRatchet, PscBlFieldRatchet, OespBlFieldRatchet, SbBlFieldRatchet,
//   OespBctFieldRatchet, SbBctFieldRatchet, BctFieldRatchet, SysFwRatchet0..3
//   Not in the spec's tables: OespOdmStatic, SbOdmStatic, RevokeOrderEnable

/// BootSecurityInfo: [3] secure boot encryption enable, [5] revocation
/// policy enable, [9] OEM fuse key load, [10] disable skip OEM
/// authentication for diagnostic boot, [13] OEM fTPM feature enable. Bits
/// not listed are reserved.
const BOOT_SECURITY_INFO_DEFINED_BITS: &[(u32, u32)] = &[(3, 3), (5, 5), (9, 10), (13, 13)];

/// SwReserved: [2:0] boot device select, [3] skip device selection straps,
/// [10] low battery check, [22] disable SC7-exit boot, [23] disable recovery
/// mode. Bits not listed are reserved.
const SW_RESERVED_DEFINED_BITS: &[(u32, u32)] = &[(0, 3), (10, 10), (22, 23)];

fuse_table! {
    FuseName, T264Values {
        SecurityMode => FuseDef::new(1).readable(),
        ArmJtagDisable => FuseDef::new(1).readable(),
        DebugAuthentication => FuseDef::new(5).readable(),
        BootSecurityInfo => FuseDef::new(32).locked().defined(BOOT_SECURITY_INFO_DEFINED_BITS).readable(),
        PscSecureBootKey => FuseDef::new(256).locked(),
        PscOemKdk0 => FuseDef::new(256).locked(),
        PscOemKdk1 => FuseDef::new(256).locked(),
        OespSecureBootKey => FuseDef::new(256).locked(),
        OespOemKdk0 => FuseDef::new(256).locked(),
        OespOemKdk1 => FuseDef::new(256).locked(),
        SbSecureBootKey => FuseDef::new(256).locked(),
        SbOemKdk0 => FuseDef::new(256).locked(),
        SbOemKdk1 => FuseDef::new(256).locked(),
        PscOdmStatic => FuseDef::new(32).locked(),
        PublicKeyHash => FuseDef::new(512).locked().readable(),
        SwReserved => FuseDef::new(24).locked().defined(SW_RESERVED_DEFINED_BITS).readable(),
        BootDevInfo => FuseDef::new(24).locked(),
        OdmInfo => FuseDef::new(16).locked().readable(),
        OdmId => FuseDef::new(64).locked().readable(),
        OptInEnable => FuseDef::new(1).locked().readable(),
        MphyOdmCalib => FuseDef::new(4).locked(),
        SecuritySwOdm => FuseDef::new(16).locked(),
        ReservedOdm0 => FuseDef::new(32).readable(),
        ReservedOdm1 => FuseDef::new(32).readable(),
        ReservedOdm2 => FuseDef::new(32).readable(),
        ReservedOdm3 => FuseDef::new(32).readable(),
        ReservedOdm4 => FuseDef::new(32).readable(),
        ReservedOdm5 => FuseDef::new(32).readable(),
        ReservedOdm6 => FuseDef::new(32).readable(),
        ReservedOdm7 => FuseDef::new(32).readable(),
        OdmLock => FuseDef::new(4).readable(),
        RevokePk0 => FuseDef::new(1),
        RevokePk1 => FuseDef::new(1),
        RevokePk2 => FuseDef::new(1),
        RevokePk3 => FuseDef::new(1),
        RevokePk4 => FuseDef::new(1),
        RevokePk5 => FuseDef::new(1),
        RevokePk6 => FuseDef::new(1),
        RevokePk7 => FuseDef::new(1),
        RevokePk8 => FuseDef::new(1),
        RevokePk9 => FuseDef::new(1),
        RevokePk10 => FuseDef::new(1),
        RevokePk11 => FuseDef::new(1),
        RevokePk12 => FuseDef::new(1),
        RevokePk13 => FuseDef::new(1),
        RevokePk14 => FuseDef::new(1),
    }
}

impl FuseSet for T264Values {
    type Name = FuseName;

    const CHIP: Chip = Chip::T264;

    const ALL: &'static [FuseName] = &FuseName::ALL;

    const READ_ONLY_NAMES: &'static [&'static str] = &["Sku", "Uid"];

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

/// A T264 fuse XML whose structure has been checked. The values and the
/// burn order cannot change after construction.
#[derive(Debug)]
pub struct T264Spec(Spec<T264Values>);

impl T264Spec {
    pub(super) fn from_document(document: &xml::Document) -> Result<T264Spec, Vec<Violation>> {
        Spec::from_document(document).map(T264Spec)
    }

    pub(super) fn fuses(&self) -> Vec<(&'static str, &FuseValue)> {
        self.0.fuses().collect()
    }

    pub(super) fn validate(&self, current: &T264Readout) -> Result<(), FuseSpecError> {
        self.0.validate(&current.0)
    }
}

/// The T264 fuse values read back from a device.
#[derive(Debug)]
pub struct T264Readout(Readout<T264Values>);

impl T264Readout {
    pub(super) fn from_map(
        readout: &BTreeMap<String, String>,
    ) -> Result<T264Readout, FuseSpecError> {
        Readout::from_map(readout).map(T264Readout)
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
        T264Values::name_from_xml(name).unwrap().def()
    }

    fn value(text: &str, bits: u32) -> FuseValue {
        FuseValue::parse(text, bits, true).ok().unwrap()
    }

    #[test]
    fn read_only_names_are_not_burnable_fuses() {
        for name in T264Values::READ_ONLY_NAMES {
            assert!(T264Values::name_from_xml(name).is_none(), "{name}");
        }
    }

    #[test]
    fn every_fuse_fits_a_fuse_value_and_has_a_slot() {
        let mut values = T264Values::default();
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
            ("ReservedOdm0", 4),
            ("ReservedOdm7", 4),
            ("OdmLock", 4),
            ("OptInEnable", 4),
            ("PublicKeyHash", 64),
            ("PscOemKdk0", 32),
            ("OespOemKdk0", 32),
            ("SbOemKdk0", 32),
            ("PscOemKdk1", 32),
            ("OespOemKdk1", 32),
            ("SbOemKdk1", 32),
            ("PscSecureBootKey", 32),
            ("OespSecureBootKey", 32),
            ("SbSecureBootKey", 32),
            ("BootSecurityInfo", 4),
            ("SecurityMode", 4),
            ("MphyOdmCalib", 4),
            ("SecuritySwOdm", 4),
            ("RevokePk0", 4),
            ("RevokePk14", 4),
        ];
        for (name, size) in reference {
            assert_eq!(def_of(name).size_bytes(), size, "{name}");
        }
    }

    #[test]
    fn readable_fuses_are_the_ones_a_real_readout_reports() {
        let values = T264Values::default();
        let readable: HashSet<&str> = FuseName::ALL
            .into_iter()
            .filter(|name| values.readable_slot(*name).is_some())
            .map(|name| name.def().name)
            .collect();
        let reported = [
            "ArmJtagDisable",
            "BootSecurityInfo",
            "DebugAuthentication",
            "OdmId",
            "OdmInfo",
            "OdmLock",
            "OptInEnable",
            "PublicKeyHash",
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
        ];
        assert_eq!(readable, reported.into_iter().collect::<HashSet<_>>());
    }

    #[test]
    fn a_readout_fills_exactly_the_readable_fuses() {
        let everything: BTreeMap<String, String> = FuseName::ALL
            .into_iter()
            .map(|name| (name.def().name.to_string(), "0".to_string()))
            .collect();
        let readout = Readout::<T264Values>::from_map(&everything).unwrap();
        for name in FuseName::ALL {
            assert_eq!(
                readout.values().get(name).is_some(),
                readout.values().readable_slot(name).is_some(),
                "{name:?}"
            );
        }
        assert_eq!(readout.len(), 18);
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
            value("0xffffd9d7", 32)
        );
        assert_eq!(
            def_of("SwReserved").reserved_bits().unwrap(),
            value("0x3ffbf0", 24)
        );
        assert!(def_of("OdmLock").reserved_bits().is_none());
    }

    #[test]
    fn only_manufacturing_fuses_are_locked_by_security_mode() {
        assert!(def_of("PublicKeyHash").locked_by_security_mode);
        assert!(def_of("OptInEnable").locked_by_security_mode);
        assert!(def_of("BootDevInfo").locked_by_security_mode);
        assert!(!def_of("SecurityMode").locked_by_security_mode);
        assert!(!def_of("ArmJtagDisable").locked_by_security_mode);
        assert!(!def_of("DebugAuthentication").locked_by_security_mode);
        assert!(!def_of("ReservedOdm0").locked_by_security_mode);
        assert!(!def_of("OdmLock").locked_by_security_mode);
        assert!(def_of("MphyOdmCalib").locked_by_security_mode);
        assert!(def_of("SecuritySwOdm").locked_by_security_mode);
        assert!(!def_of("RevokePk0").locked_by_security_mode);
        assert!(!def_of("RevokePk14").locked_by_security_mode);
    }
}
