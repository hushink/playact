//! Deterministic seed derivation for tree instances.
//!
//! Random nodes (`RandomSelector`, `WeightedRandomSelector`, `Probability`)
//! accept an explicit seed. [`crate::BehaviorTree::reseed`] uses
//! [`derive_seed`] to give every node in a tree a distinct, reproducible seed
//! derived from one instance seed, so the same tree blueprint can produce
//! independent behavior for each AI without threading seeds through every
//! construction call.

const ZERO_FALLBACK: u64 = 0x9E37_79B9_7F4A_7C15;

/// Derives a non-zero deterministic seed for a child position.
///
/// The same `(seed, index)` pair always yields the same result, and different
/// indices (or seeds) yield unrelated-looking values.
#[must_use]
pub fn derive_seed(seed: u64, index: u64) -> u64 {
    let mut value = seed.wrapping_add(
        0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(index.wrapping_add(1)),
    );
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let value = value ^ (value >> 31);
    if value == 0 { ZERO_FALLBACK } else { value }
}

/// Replaces a zero seed with the fixed non-zero fallback used by random nodes.
pub(crate) const fn normalize_seed(seed: u64) -> u64 {
    if seed == 0 { ZERO_FALLBACK } else { seed }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_seeds_are_deterministic_and_non_zero() {
        assert_eq!(derive_seed(0, 0), derive_seed(0, 0));
        assert_ne!(derive_seed(0, 0), 0);
        assert_ne!(derive_seed(0, 0), derive_seed(0, 1));
        assert_ne!(derive_seed(1, 0), derive_seed(2, 0));
        assert_eq!(normalize_seed(0), ZERO_FALLBACK);
        assert_eq!(normalize_seed(7), 7);
    }
}
