use std::fmt;

use thiserror::Error;

const WORDS: usize = 9;

/// The widest fuse value that can be held. The widest T234 fuse is 521 bits.
pub(super) const MAX_BITS: u32 = WORDS as u32 * 64;

/// Two fuse values of different widths were combined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("fuse values of {left} and {right} bits cannot be combined")]
pub struct WidthMismatch {
    pub left: u32,
    pub right: u32,
}

/// Why a fuse value could not be read from text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ValueError {
    Malformed,
    TooWide { bits: u32 },
}

/// A fuse value together with the width of the fuse it belongs to. Bits at
/// or above the width are always zero. Values of different widths are
/// never equal and cannot be combined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuseValue {
    words: [u64; WORDS],
    bits: u32,
}

impl FuseValue {
    pub(super) fn zero(bits: u32) -> Self {
        assert!(bits <= MAX_BITS, "{bits} bits do not fit a fuse value");
        FuseValue {
            words: [0; WORDS],
            bits,
        }
    }

    /// Builds a value with the bits of the inclusive ranges set.
    pub(super) fn from_bit_ranges(bits: u32, ranges: &[(u32, u32)]) -> Self {
        let mut value = FuseValue::zero(bits);
        for &(low, high) in ranges {
            assert!(
                low <= high && high < bits,
                "bit range {low}..={high} is outside {bits} bits"
            );
            for bit in low..=high {
                value.words[(bit / 64) as usize] |= 1 << (bit % 64);
            }
        }
        value
    }

    /// Parses hex digits, optionally prefixed with `0x`. Leading zeros are
    /// not required, so `0x2` and `0x00000002` are the same value.
    pub(super) fn parse(text: &str, bits: u32, require_prefix: bool) -> Result<Self, ValueError> {
        let digits = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            Some(digits) => digits,
            None if require_prefix => return Err(ValueError::Malformed),
            None => text,
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ValueError::Malformed);
        }
        let digits = digits.trim_start_matches('0');
        let needed_bits = digits
            .chars()
            .next()
            .and_then(|first| first.to_digit(16))
            .map_or(0, |first| {
                let lower_bits = (digits.len() - 1).saturating_mul(4);
                let total = lower_bits.saturating_add((u32::BITS - first.leading_zeros()) as usize);
                u32::try_from(total).unwrap_or(u32::MAX)
            });
        if needed_bits > bits {
            return Err(ValueError::TooWide { bits: needed_bits });
        }
        let mut value = FuseValue::zero(bits);
        for (index, digit) in digits.chars().rev().enumerate() {
            let nibble = u64::from(digit.to_digit(16).ok_or(ValueError::Malformed)?);
            value.words[index / 16] |= nibble << ((index % 16) * 4);
        }
        Ok(value)
    }

    pub fn bits(&self) -> u32 {
        self.bits
    }

    /// Whether bit `index` is set. A bit at or above the width is not set.
    pub(super) fn bit(&self, index: u32) -> bool {
        index < self.bits && self.words[(index / 64) as usize] & (1 << (index % 64)) != 0
    }

    pub fn is_zero(&self) -> bool {
        self.words.iter().all(|&word| word == 0)
    }

    pub fn and(&self, other: &FuseValue) -> Result<FuseValue, WidthMismatch> {
        self.combine(other, |a, b| a & b)
    }

    pub fn or(&self, other: &FuseValue) -> Result<FuseValue, WidthMismatch> {
        self.combine(other, |a, b| a | b)
    }

    pub fn xor(&self, other: &FuseValue) -> Result<FuseValue, WidthMismatch> {
        self.combine(other, |a, b| a ^ b)
    }

    /// Flips every bit inside the width. Bits at or above it stay zero.
    pub fn not(&self) -> FuseValue {
        let mut flipped = FuseValue {
            words: self.words.map(|word| !word),
            bits: self.bits,
        };
        let whole_words = (self.bits / 64) as usize;
        let partial_bits = self.bits % 64;
        let mut first_unused = whole_words;
        if partial_bits != 0 {
            flipped.words[whole_words] &= (1u64 << partial_bits) - 1;
            first_unused += 1;
        }
        for word in &mut flipped.words[first_unused..] {
            *word = 0;
        }
        flipped
    }

    fn combine(
        &self,
        other: &FuseValue,
        op: impl Fn(u64, u64) -> u64,
    ) -> Result<FuseValue, WidthMismatch> {
        if self.bits != other.bits {
            return Err(WidthMismatch {
                left: self.bits,
                right: other.bits,
            });
        }
        let mut words = [0; WORDS];
        for ((out, &a), &b) in words.iter_mut().zip(&self.words).zip(&other.words) {
            *out = op(a, b);
        }
        Ok(FuseValue {
            words,
            bits: self.bits,
        })
    }
}

impl fmt::Display for FuseValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits: String = self
            .words
            .iter()
            .rev()
            .map(|word| format!("{word:016x}"))
            .collect();
        let trimmed = digits.trim_start_matches('0');
        write!(f, "0x{}", if trimmed.is_empty() { "0" } else { trimmed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str, bits: u32) -> FuseValue {
        FuseValue::parse(text, bits, true).ok().unwrap()
    }

    #[test]
    fn parsing_ignores_leading_zeros_and_displays_without_padding() {
        assert_eq!(value("0x00000003", 4), value("0x3", 4));
        assert_eq!(value("0x00000003", 32).to_string(), "0x3");
        assert_eq!(value("0x0", 32).to_string(), "0x0");
        assert_eq!(value("0X1F", 5).to_string(), "0x1f");
    }

    #[test]
    fn parsing_without_a_required_prefix_accepts_both_forms() {
        assert_eq!(
            FuseValue::parse("1e0", 32, false).ok().unwrap(),
            FuseValue::parse("0x1e0", 32, false).ok().unwrap()
        );
        for bad in ["1e0", "", "0x", "0xzz", "0x 2", "-0x2", "0x2g"] {
            assert_eq!(
                FuseValue::parse(bad, 32, true).err(),
                Some(ValueError::Malformed),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn parsing_rejects_values_wider_than_the_fuse() {
        assert_eq!(
            FuseValue::parse("0x3", 1, true).err(),
            Some(ValueError::TooWide { bits: 2 })
        );
        assert!(FuseValue::parse("0x1f", 5, true).is_ok());
        assert_eq!(
            FuseValue::parse("0x20", 5, true).err(),
            Some(ValueError::TooWide { bits: 6 })
        );
        assert_eq!(
            FuseValue::parse(&format!("0x{}", "f".repeat(200)), 512, true).err(),
            Some(ValueError::TooWide { bits: 800 })
        );
    }

    #[test]
    fn the_widest_values_round_trip() {
        let all_ones = "f".repeat(128);
        assert_eq!(
            value(&format!("0x{all_ones}"), 512).to_string(),
            format!("0x{all_ones}")
        );
        let p521 = format!("0x1{}", "0".repeat(130));
        assert_eq!(value(&p521, 521).to_string(), p521);
        assert!(FuseValue::parse(&format!("0x2{}", "0".repeat(130)), 521, true).is_err());
    }

    #[test]
    fn values_of_different_widths_are_not_equal() {
        assert_ne!(value("0x3", 4), value("0x3", 32));
        assert_eq!(value("0x3", 4).bits(), 4);
    }

    #[test]
    fn bitwise_operations_work_on_equal_widths() {
        let a = value("0x6", 4);
        let b = value("0x5", 4);
        assert_eq!(a.and(&b).unwrap(), value("0x4", 4));
        assert_eq!(a.or(&b).unwrap(), value("0x7", 4));
        assert_eq!(a.xor(&b).unwrap(), value("0x3", 4));
    }

    #[test]
    fn bitwise_operations_refuse_different_widths() {
        let narrow = value("0x1", 4);
        let wide = value("0x1", 32);
        let expected = WidthMismatch { left: 4, right: 32 };
        assert_eq!(narrow.and(&wide), Err(expected));
        assert_eq!(narrow.or(&wide), Err(expected));
        assert_eq!(narrow.xor(&wide), Err(expected));
    }

    #[test]
    fn not_flips_only_the_bits_inside_the_width() {
        assert_eq!(value("0x5", 4).not(), value("0xa", 4));
        assert_eq!(value("0x0", 24).not(), value("0xffffff", 24));
        assert_eq!(value("0x0", 64).not(), value("0xffffffffffffffff", 64));
        assert_eq!(
            value("0x0", 521).not().to_string(),
            format!("0x1{}", "f".repeat(130))
        );
        assert!(value("0xff", 8).not().is_zero());
    }

    #[test]
    fn bit_ranges_set_inclusive_bits() {
        assert_eq!(
            FuseValue::from_bit_ranges(32, &[(0, 3), (9, 9)]),
            value("0x20f", 32)
        );
        assert!(FuseValue::from_bit_ranges(32, &[]).is_zero());
    }
}
