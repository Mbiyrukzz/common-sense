//! Numbers that look random, but are the same for the same seed.

/// A SplitMix64 generator. Also gives good numbers for seeds that are small.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Random(seed)
    }

    /// Any number.
    pub fn number(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut n = self.0;
        n = (n ^ (n >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        n ^ (n >> 31)
    }

    /// One of the numbers from 0 to `count - 1`.
    pub fn below(&mut self, count: u64) -> u64 {
        self.number() % count
    }
}
