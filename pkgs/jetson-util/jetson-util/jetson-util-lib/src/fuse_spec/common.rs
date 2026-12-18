use std::collections::BTreeMap;
use std::fmt;

use super::value::{FuseValue, ValueError, WidthMismatch};
use super::{xml, FuseSpecError, Violation};
use crate::types::Chip;

const LOG_TARGET: &str = "fuse-spec";

/// The name and the width of a fuse, and what the fuse specification says
/// about burning it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FuseDef {
    /// The name used by the XML's `name` attribute.
    pub(super) name: &'static str,
    /// How many bits of the fuse hold a value.
    pub(super) bits: u32,
    /// Inclusive bit ranges that have a defined meaning. Every other bit
    /// inside `bits` is reserved by NVIDIA, who may set it at any time, so a
    /// burn must leave it at its current value. None means the fuse has no
    /// reserved bits.
    pub(super) defined_bits: Option<&'static [(u32, u32)]>,
    /// Burning SecurityMode locks this fuse, so it must be listed before it.
    pub(super) locked_by_security_mode: bool,
    /// The BSP's fuse readback reports this fuse.
    pub(super) readable: bool,
}

impl FuseDef {
    pub(super) const fn new(bits: u32) -> Self {
        FuseDef {
            name: "",
            bits,
            defined_bits: None,
            locked_by_security_mode: false,
            readable: false,
        }
    }

    pub(super) const fn named(self, name: &'static str) -> Self {
        FuseDef { name, ..self }
    }

    pub(super) const fn readable(self) -> Self {
        FuseDef {
            readable: true,
            ..self
        }
    }

    pub(super) const fn locked(self) -> Self {
        FuseDef {
            locked_by_security_mode: true,
            ..self
        }
    }

    pub(super) const fn defined(self, ranges: &'static [(u32, u32)]) -> Self {
        FuseDef {
            defined_bits: Some(ranges),
            ..self
        }
    }

    /// The value of the XML `size` attribute: the fuse's bits rounded up to
    /// whole 32-bit registers.
    pub(super) const fn size_bytes(&self) -> u32 {
        self.bits.div_ceil(32) * 4
    }

    pub(super) fn reserved_bits(&self) -> Option<FuseValue> {
        let defined = self.defined_bits?;
        Some(FuseValue::from_bit_ranges(self.bits, defined).not())
    }
}

/// Declares the fuses of one chip once: the name enum, `ALL`, `def()` and the struct that holds
/// one optional value per fuse. Each row gives the variant and its `FuseDef` without a name,
/// because the variant name is the XML name. The variants are in the order of the fuse
/// specification, and the values are stored in that order.
macro_rules! fuse_table {
    ($names:ident, $values:ident { $($variant:ident => $def:expr,)+ }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub(super) enum $names {
            $($variant),+
        }

        impl $names {
            pub(super) const ALL: [$names; [$($names::$variant),+].len()] =
                [$($names::$variant),+];

            pub(super) const fn def(self) -> $crate::fuse_spec::common::FuseDef {
                match self {
                    $($names::$variant => {
                        let def: $crate::fuse_spec::common::FuseDef = $def;
                        def.named(stringify!($variant))
                    })+
                }
            }
        }

        impl From<$names> for usize {
            fn from(name: $names) -> usize {
                name as usize
            }
        }

        #[derive(Debug)]
        pub(super) struct $values {
            slots: [Option<$crate::fuse_spec::value::FuseValue>; $names::ALL.len()],
        }

        impl Default for $values {
            fn default() -> Self {
                $values {
                    slots: std::array::from_fn(|_| None),
                }
            }
        }
    };
}

pub(super) use fuse_table;

/// The fuses of one chip and where their values are kept. Each chip
/// implements this once, with plain data and no logic.
pub(super) trait FuseSet: Default + fmt::Debug {
    type Name: Copy + PartialEq + fmt::Debug + Into<usize> + 'static;

    /// The chip that the fuses belong to.
    const CHIP: Chip;

    /// Every burnable fuse in the order of the fuse specification.
    const ALL: &'static [Self::Name];

    /// Names that the fuse readback shows but that an OEM never burns.
    const READ_ONLY_NAMES: &'static [&'static str];

    /// Pairs of fuses that the fuse tool refuses to burn together.
    const CONFLICTS: &'static [(Self::Name, Self::Name)] = &[];

    /// The fuse whose bits lock other fuses, with the fuses that its bits lock in the order of
    /// the bits: bit i locks the i-th fuse.
    const ODM_LOCK: Option<(Self::Name, &'static [Self::Name])> = None;

    /// The fuse that locks the fuses whose `FuseDef` has `locked_by_security_mode` set.
    const SECURITY_MODE: Self::Name;

    fn def(name: Self::Name) -> FuseDef;

    /// One value per fuse in the order of `ALL`.
    fn slots(&self) -> &[Option<FuseValue>];

    fn slots_mut(&mut self) -> &mut [Option<FuseValue>];

    fn slot(&self, name: Self::Name) -> &Option<FuseValue> {
        &self.slots()[name.into()]
    }

    fn slot_mut(&mut self, name: Self::Name) -> &mut Option<FuseValue> {
        &mut self.slots_mut()[name.into()]
    }

    /// None for a fuse without a readback. Some(None) for a fuse with a
    /// readback that the readout does not have.
    fn readable_slot(&self, name: Self::Name) -> Option<&Option<FuseValue>> {
        Self::def(name).readable.then(|| self.slot(name))
    }

    /// Builds the values of the fuses that have a readback with `read` and
    /// leaves every other fuse empty.
    fn from_readable(
        read: &dyn Fn(Self::Name) -> Result<Option<FuseValue>, FuseSpecError>,
    ) -> Result<Self, FuseSpecError> {
        let mut values = Self::default();
        for &name in Self::ALL {
            if Self::def(name).readable {
                *values.slot_mut(name) = read(name)?;
            }
        }
        Ok(values)
    }

    fn name_from_xml(name: &str) -> Option<Self::Name> {
        Self::ALL
            .iter()
            .copied()
            .find(|fuse| Self::def(*fuse).name == name)
    }

    fn get(&self, name: Self::Name) -> Option<&FuseValue> {
        self.slot(name).as_ref()
    }

    fn len(&self) -> usize {
        Self::ALL
            .iter()
            .filter(|name| self.get(**name).is_some())
            .count()
    }
}

/// A fuse XML whose structure has been checked. The values and the burn
/// order cannot change after construction.
#[derive(Debug)]
pub(super) struct Spec<S: FuseSet> {
    values: Box<S>,
    order: Vec<S::Name>,
}

impl<S: FuseSet> Spec<S> {
    /// Every violation found is reported, i.e., an early violation does not
    /// short circuit.
    pub(super) fn from_document(document: &xml::Document) -> Result<Spec<S>, Vec<Violation>> {
        let mut values = Box::<S>::default();
        let mut listed: Vec<S::Name> = Vec::new();
        let mut violations = Vec::new();
        log::debug!(
            target: LOG_TARGET,
            "{:?}: checking the structure of {} fuse(s) listed in the XML",
            S::CHIP,
            document.fuses.len()
        );
        for entry in &document.fuses {
            let name = entry.name.clone();
            let Some(fuse) = S::name_from_xml(&entry.name) else {
                if S::READ_ONLY_NAMES.contains(&entry.name.as_str()) {
                    log::trace!(target: LOG_TARGET, "{:?}: {name}: read-only fuse, FAIL", S::CHIP);
                    violations.push(Violation::ReadOnlyFuse { name });
                } else {
                    log::trace!(target: LOG_TARGET, "{:?}: {name}: unknown fuse name, FAIL", S::CHIP);
                    violations.push(Violation::UnknownFuse { name });
                }
                continue;
            };
            log::trace!(target: LOG_TARGET, "{:?}: {name}: known and burnable, ok", S::CHIP);
            if listed.contains(&fuse) {
                log::trace!(target: LOG_TARGET, "{:?}: {name}: listed more than once, FAIL", S::CHIP);
                violations.push(Violation::DuplicateFuse { name });
                continue;
            }
            log::trace!(target: LOG_TARGET, "{:?}: {name}: listed once, ok", S::CHIP);
            listed.push(fuse);
            let def = S::def(fuse);
            if entry.size == def.size_bytes() {
                log::trace!(
                    target: LOG_TARGET,
                    "{:?}: {name}: size {} matches the fuse, ok",
                    S::CHIP,
                    entry.size
                );
            } else {
                log::trace!(
                    target: LOG_TARGET,
                    "{:?}: {name}: size {} but the fuse is {} bytes, FAIL",
                    S::CHIP,
                    entry.size,
                    def.size_bytes()
                );
                violations.push(Violation::BadSize {
                    name: name.clone(),
                    declared: entry.size,
                    expected: def.size_bytes(),
                });
            }
            match FuseValue::parse(entry.value.trim(), def.bits, true) {
                Ok(value) => {
                    log::trace!(
                        target: LOG_TARGET,
                        "{:?}: {name}: value is hex and fits {} bits, ok",
                        S::CHIP,
                        def.bits
                    );
                    *values.slot_mut(fuse) = Some(value);
                }
                Err(ValueError::Malformed) => {
                    log::trace!(
                        target: LOG_TARGET,
                        "{:?}: {name}: value is not 0x followed by hex digits, FAIL",
                        S::CHIP
                    );
                    violations.push(Violation::BadValue {
                        name,
                        value: entry.value.clone(),
                    });
                }
                Err(ValueError::TooWide { bits }) => {
                    log::trace!(
                        target: LOG_TARGET,
                        "{:?}: {name}: value needs {bits} bits but the fuse has {}, FAIL",
                        S::CHIP,
                        def.bits
                    );
                    violations.push(Violation::ValueTooWide {
                        name,
                        value: entry.value.clone(),
                        needed_bits: bits,
                        fuse_bits: def.bits,
                    });
                }
            }
        }
        check_conflicts::<S>(&listed, &mut violations);
        check_order::<S>(&listed, &mut violations);
        check_lock_order::<S>(&listed, &values, &mut violations);
        if violations.is_empty() {
            log::debug!(
                target: LOG_TARGET,
                "{:?}: the XML is structurally valid, burn order: {}",
                S::CHIP,
                listed
                    .iter()
                    .map(|name| S::def(*name).name)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            Ok(Spec {
                values,
                order: listed,
            })
        } else {
            log::debug!(
                target: LOG_TARGET,
                "{:?}: the XML has {} violation(s)",
                S::CHIP,
                violations.len()
            );
            Err(violations)
        }
    }

    /// The fuses in burn order with their names and target values.
    pub(super) fn fuses(&self) -> impl Iterator<Item = (&'static str, &FuseValue)> {
        self.order.iter().filter_map(|name| {
            self.values
                .get(*name)
                .map(|value| (S::def(*name).name, value))
        })
    }

    /// Checks the target values against the readout. A readable fuse's
    /// target must keep every bit that is already set, must change the fuse,
    /// and must leave its reserved bits as they are. Every violation found
    /// is reported at once.
    pub(super) fn validate(&self, current: &Readout<S>) -> Result<(), FuseSpecError> {
        let mut violations = Vec::new();
        log::debug!(
            target: LOG_TARGET,
            "{:?}: checking {} target fuse(s) against a readout of {} fuse(s)",
            S::CHIP,
            self.order.len(),
            current.len()
        );
        for name in &self.order {
            let def = S::def(*name);
            let Some(target) = self.values.get(*name) else {
                continue;
            };
            let Some(readout) = current.0.readable_slot(*name) else {
                log::debug!(
                    target: LOG_TARGET,
                    "{:?}: {}: no fuse readback, not checked against the device",
                    S::CHIP,
                    def.name
                );
                continue;
            };
            let Some(present) = readout else {
                log::trace!(
                    target: LOG_TARGET,
                    "{:?}: {}: has a readback but the readout has no value, FAIL",
                    S::CHIP,
                    def.name
                );
                log::debug!(target: LOG_TARGET, "{:?}: {}: 1 violation", S::CHIP, def.name);
                violations.push(Violation::MissingFromReadout {
                    name: def.name.to_string(),
                });
                continue;
            };
            let before = violations.len();
            check_readable(S::CHIP, &def, present, target, &mut violations)?;
            log::debug!(
                target: LOG_TARGET,
                "{:?}: {}: checked against the readout, {} violation(s)",
                S::CHIP,
                def.name,
                violations.len() - before
            );
        }
        check_locked_banks::<S>(&self.order, current, &mut violations);
        check_locked_by_security_mode::<S>(&self.order, current, &mut violations);
        if violations.is_empty() {
            log::debug!(target: LOG_TARGET, "{:?}: the target is valid for the readout", S::CHIP);
            Ok(())
        } else {
            log::debug!(
                target: LOG_TARGET,
                "{:?}: the target has {} violation(s) against the readout",
                S::CHIP,
                violations.len()
            );
            Err(FuseSpecError::Invalid(violations))
        }
    }
}

fn check_readable(
    chip: Chip,
    def: &FuseDef,
    present: &FuseValue,
    target: &FuseValue,
    violations: &mut Vec<Violation>,
) -> Result<(), FuseSpecError> {
    let width_mismatch = |source: WidthMismatch| FuseSpecError::WidthMismatch {
        fuse: def.name,
        source,
    };
    let name = def.name.to_string();
    let cleared = present.and(&target.not()).map_err(width_mismatch)?;
    log::trace!(
        target: LOG_TARGET,
        "{chip:?}: {name}: target keeps every bit already set: {}",
        if cleared.is_zero() { "ok" } else { "FAIL" }
    );
    if !cleared.is_zero() {
        violations.push(Violation::CannotUnsetBits {
            name: name.clone(),
            current: present.to_string(),
            target: target.to_string(),
            cleared: cleared.to_string(),
        });
    }
    if present == target {
        log::trace!(target: LOG_TARGET, "{chip:?}: {name}: target equals the current value, FAIL");
        violations.push(Violation::NoOpWrite { name });
        return Ok(());
    }
    log::trace!(target: LOG_TARGET, "{chip:?}: {name}: target differs from the current value, ok");
    let Some(reserved) = def.reserved_bits() else {
        log::trace!(target: LOG_TARGET, "{chip:?}: {name}: no reserved bits, ok");
        return Ok(());
    };
    let changed = present
        .xor(target)
        .and_then(|differing| differing.and(&reserved))
        .map_err(width_mismatch)?;
    log::trace!(
        target: LOG_TARGET,
        "{chip:?}: {name}: reserved bits keep their current value: {}",
        if changed.is_zero() { "ok" } else { "FAIL" }
    );
    if !changed.is_zero() {
        violations.push(Violation::ReservedBitsChanged {
            name,
            current: present.to_string(),
            target: target.to_string(),
            changed: changed.to_string(),
        });
    }
    Ok(())
}

/// Checks that no two listed fuses are a pair that cannot be burned together.
fn check_conflicts<S: FuseSet>(listed: &[S::Name], violations: &mut Vec<Violation>) {
    for (first, second) in S::CONFLICTS {
        let conflicting = listed.contains(first) && listed.contains(second);
        log::trace!(
            target: LOG_TARGET,
            "{:?}: {} and {} are not burned together: {}",
            S::CHIP,
            S::def(*first).name,
            S::def(*second).name,
            if conflicting { "FAIL" } else { "ok" }
        );
        if conflicting {
            violations.push(Violation::ConflictingFuses {
                name: S::def(*first).name.to_string(),
                other: S::def(*second).name.to_string(),
            });
        }
    }
}

/// Checks the burn order of the known fuses in the file, whether or not
/// their values are valid.
fn check_order<S: FuseSet>(listed: &[S::Name], violations: &mut Vec<Violation>) {
    let security_mode_name = S::def(S::SECURITY_MODE).name;
    let Some(security_mode) = listed.iter().position(|name| *name == S::SECURITY_MODE) else {
        log::trace!(
            target: LOG_TARGET,
            "{:?}: {security_mode_name} is not listed, burn order not checked",
            S::CHIP
        );
        return;
    };
    for name in &listed[security_mode + 1..] {
        let def = S::def(*name);
        log::trace!(
            target: LOG_TARGET,
            "{:?}: {} is listed after {security_mode_name}: {}",
            S::CHIP,
            def.name,
            if def.locked_by_security_mode { "FAIL, it is locked by it" } else { "ok, it is not locked by it" }
        );
        if def.locked_by_security_mode {
            violations.push(Violation::LockedFuseAfterSecurityMode {
                name: def.name.to_string(),
            });
        }
    }
}

/// Checks that no fuse is listed after the lock bit that locks it.
fn check_lock_order<S: FuseSet>(listed: &[S::Name], values: &S, violations: &mut Vec<Violation>) {
    let Some((lock, locked)) = S::ODM_LOCK else {
        return;
    };
    let Some(lock_position) = listed.iter().position(|name| *name == lock) else {
        return;
    };
    let Some(lock_value) = values.get(lock) else {
        return;
    };
    for (bit, name) in locked.iter().enumerate() {
        let Some(position) = listed.iter().position(|listed| listed == name) else {
            continue;
        };
        let set_before = position > lock_position && lock_value.bit(bit as u32);
        log::trace!(
            target: LOG_TARGET,
            "{:?}: {} is listed after {} bit {bit}, which is {}: {}",
            S::CHIP,
            S::def(*name).name,
            S::def(lock).name,
            if lock_value.bit(bit as u32) { "set" } else { "not set" },
            if set_before { "FAIL" } else { "ok" }
        );
        if set_before {
            violations.push(Violation::LockedBeforeBurn {
                name: S::def(*name).name.to_string(),
                lock: S::def(lock).name.to_string(),
            });
        }
    }
}

/// Checks that no listed fuse is locked by a lock bit that the device already has set.
fn check_locked_banks<S: FuseSet>(
    listed: &[S::Name],
    current: &Readout<S>,
    violations: &mut Vec<Violation>,
) {
    let Some((lock, locked)) = S::ODM_LOCK else {
        return;
    };
    let Some(present) = current.0.get(lock) else {
        let bank_listed = locked.iter().any(|name| listed.contains(name));
        log::trace!(
            target: LOG_TARGET,
            "{:?}: {} is not in the readout and a bank that it locks is listed: {}",
            S::CHIP,
            S::def(lock).name,
            if bank_listed && !listed.contains(&lock) { "FAIL" } else { "ok" }
        );
        if bank_listed && !listed.contains(&lock) {
            violations.push(Violation::MissingFromReadout {
                name: S::def(lock).name.to_string(),
            });
        }
        return;
    };
    for (bit, name) in locked.iter().enumerate() {
        if !listed.contains(name) {
            continue;
        }
        let is_locked = present.bit(bit as u32);
        log::trace!(
            target: LOG_TARGET,
            "{:?}: {} is listed and {} bit {bit} is {} on the device: {}",
            S::CHIP,
            S::def(*name).name,
            S::def(lock).name,
            if is_locked { "set" } else { "not set" },
            if is_locked { "FAIL" } else { "ok" }
        );
        if is_locked {
            violations.push(Violation::AlreadyLocked {
                name: S::def(*name).name.to_string(),
                lock: S::def(lock).name.to_string(),
            });
        }
    }
}

/// Checks that no listed fuse is locked by a SecurityMode that the device already has set.
fn check_locked_by_security_mode<S: FuseSet>(
    listed: &[S::Name],
    current: &Readout<S>,
    violations: &mut Vec<Violation>,
) {
    let security_mode = S::SECURITY_MODE;
    let security_mode_name = S::def(security_mode).name;
    let Some(present) = current.0.get(security_mode) else {
        let locked_fuse_listed = listed
            .iter()
            .any(|name| S::def(*name).locked_by_security_mode);
        let missing = locked_fuse_listed && !listed.contains(&security_mode);
        log::trace!(
            target: LOG_TARGET,
            "{:?}: {security_mode_name} is not in the readout and a fuse that it locks is listed: {}",
            S::CHIP,
            if missing { "FAIL" } else { "ok" }
        );
        if missing {
            violations.push(Violation::MissingFromReadout {
                name: security_mode_name.to_string(),
            });
        }
        return;
    };
    let is_set = !present.is_zero();
    log::trace!(
        target: LOG_TARGET,
        "{:?}: {security_mode_name} is {} on the device",
        S::CHIP,
        if is_set { "set" } else { "not set" }
    );
    if !is_set {
        return;
    }
    for name in listed {
        let def = S::def(*name);
        log::trace!(
            target: LOG_TARGET,
            "{:?}: {} is listed and {}: {}",
            S::CHIP,
            def.name,
            if def.locked_by_security_mode { "locked by it" } else { "not locked by it" },
            if def.locked_by_security_mode { "FAIL" } else { "ok" }
        );
        if def.locked_by_security_mode {
            violations.push(Violation::AlreadyLocked {
                name: def.name.to_string(),
                lock: security_mode_name.to_string(),
            });
        }
    }
}

/// The fuse values read back from a device. Only the fuses that the
/// device's fuse readback reports are ever set.
#[derive(Debug)]
pub(super) struct Readout<S: FuseSet>(Box<S>);

impl<S: FuseSet> Readout<S> {
    /// Parses the readout's `name -> hex` map, such as `Mb2Info::fuses`.
    /// Values may have a `0x` prefix. Names without a readback are ignored.
    pub(super) fn from_map(
        readout: &BTreeMap<String, String>,
    ) -> Result<Readout<S>, FuseSpecError> {
        let read = |name: S::Name| -> Result<Option<FuseValue>, FuseSpecError> {
            let def = S::def(name);
            let Some(text) = readout.get(def.name) else {
                return Ok(None);
            };
            FuseValue::parse(text.trim(), def.bits, false)
                .map(Some)
                .map_err(|error| {
                    let why = match error {
                        ValueError::Malformed => "not a hex number".to_string(),
                        ValueError::TooWide { bits } => {
                            format!("{bits} bits do not fit the fuse's {} bits", def.bits)
                        }
                    };
                    FuseSpecError::Readout(format!("{:?}: value {text:?} is {why}", def.name))
                })
        };
        S::from_readable(&read).map(|values| Readout(Box::new(values)))
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    #[cfg(test)]
    pub(super) fn values(&self) -> &S {
        &self.0
    }
}
