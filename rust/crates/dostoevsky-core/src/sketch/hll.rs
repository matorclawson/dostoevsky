//! Mirrors `sketch/hll.go`. Row 13 of the port.

use super::Error;
use dostoevsky_format::sha256;

/// Estimates the number of distinct byte strings. Go's `HyperLogLog`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HyperLogLog {
    precision: u8,
    registers: Vec<u8>,
}

impl HyperLogLog {
    /// Allocates 2^precision bytes for a precision from 4 to 18. Go's `NewHyperLogLog`.
    pub fn new(precision: u8) -> Result<HyperLogLog, Error> {
        if !(4..=18).contains(&precision) {
            return Err(Error("precision must be between 4 and 18"));
        }
        Ok(HyperLogLog {
            precision,
            registers: vec![0; 1 << precision],
        })
    }

    /// Go's `Add`.
    pub fn add(&mut self, value: &[u8]) {
        let hash = sha256::digest(value);
        let x = u64::from_be_bytes(hash[..8].try_into().expect("eight bytes"));
        let index = (x >> (64 - self.precision)) as usize;
        let rank = ((x << self.precision) | (1u64 << (self.precision - 1))).leading_zeros() + 1;
        if rank as u8 > self.registers[index] {
            self.registers[index] = rank as u8;
        }
    }

    /// Combines sketches with the same precision. Go's `Merge`, which also refuses no sketch at all.
    pub fn merge(&mut self, other: &HyperLogLog) -> Result<(), Error> {
        if self.precision != other.precision {
            return Err(Error("incompatible precision"));
        }
        for (mine, theirs) in self.registers.iter_mut().zip(&other.registers) {
            *mine = (*mine).max(*theirs);
        }
        Ok(())
    }

    /// An approximate distinct count. Go's `Estimate`.
    pub fn estimate(&self) -> f64 {
        let m = self.registers.len() as f64;
        let mut sum = 0.0f64;
        let mut zeros = 0usize;
        for &v in &self.registers {
            sum += two_to_minus(v);
            if v == 0 {
                zeros += 1;
            }
        }
        let alpha = match self.registers.len() {
            16 => 0.673,
            32 => 0.697,
            64 => 0.709,
            _ => 0.7213 / (1.0 + 1.079 / m),
        };
        let estimate = alpha * m * m / sum;
        if estimate <= 2.5 * m && zeros > 0 {
            return m * (m / zeros as f64).ln();
        }
        estimate
    }

    /// Go's `MarshalBinary`: `HLL1`, the precision, the registers.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(5 + self.registers.len());
        out.extend_from_slice(b"HLL1");
        out.push(self.precision);
        out.extend_from_slice(&self.registers);
        out
    }

    /// Go's `UnmarshalBinary`, into a new sketch.
    pub fn from_bytes(data: &[u8]) -> Result<HyperLogLog, Error> {
        if data.len() < 5 || &data[..4] != b"HLL1" {
            return Err(Error("invalid sketch"));
        }
        let p = data[4];
        if !(4..=18).contains(&p) || data.len() != 5 + (1usize << p) {
            return Err(Error("invalid sketch size"));
        }
        if data[5..].iter().any(|&v| v > 65 - p) {
            return Err(Error("invalid register"));
        }
        Ok(HyperLogLog {
            precision: p,
            registers: data[5..].to_vec(),
        })
    }
}

/// Go's `math.Ldexp(1, -v)`, exactly: a register is at most 61, so the result is a power of two that an `f64`
/// holds as it is.
fn two_to_minus(v: u8) -> f64 {
    f64::from_bits((1023 - u64::from(v)) << 52)
}

#[cfg(test)]
pub(crate) mod tests {
    //! Go's `hll_test.go` and the HyperLogLog tests of `accuracy_test.go`.
    use super::*;

    fn key(i: usize) -> Vec<u8> {
        format!("key-{i}").into_bytes()
    }

    /// Four standard errors of a sketch of the precision.
    fn bound(p: u8) -> f64 {
        4.0 * 1.04 / ((1u64 << p) as f64).sqrt()
    }

    fn within(label: &str, got: f64, want: usize, p: u8) {
        if want == 0 {
            assert_eq!(got, 0.0, "{label}: empty sketch estimates {got}");
            return;
        }
        let rel = (got - want as f64).abs() / want as f64;
        assert!(
            rel <= bound(p),
            "{label}: estimate {got:.1} for {want} distinct, relative error {rel:.4}"
        );
    }

    /// A generator of numbers for the tests that Go's seeds its own for: the same every run.
    pub(crate) struct Numbers(pub u64);

    impl Numbers {
        pub(crate) fn below(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) % n
        }
    }

    #[test]
    fn hyper_log_log() {
        let (mut a, mut b) = (HyperLogLog::new(14).unwrap(), HyperLogLog::new(14).unwrap());
        assert_eq!(a.estimate(), 0.0, "empty estimate");
        for i in 0..100000 {
            let v = i.to_string().into_bytes();
            if i % 2 == 0 {
                a.add(&v);
            } else {
                b.add(&v);
            }
        }
        a.merge(&b).unwrap();
        assert!((a.estimate() - 100000.0).abs() <= 4000.0, "{}", a.estimate());
        let raw = a.to_bytes();
        let restored = HyperLogLog::from_bytes(&raw).unwrap();
        assert_eq!(restored.estimate(), a.estimate());
        assert!(
            HyperLogLog::from_bytes(&raw[..raw.len() - 1]).is_err(),
            "truncated sketch accepted"
        );
    }

    #[test]
    fn what_is_refused_is_refused_in_gos_words() {
        for p in [0, 3, 19, 255] {
            assert_eq!(
                HyperLogLog::new(p).unwrap_err().to_string(),
                "precision must be between 4 and 18"
            );
        }
        for data in [&b""[..], b"HLL1", b"HLL2\x04aaaaaaaaaaaaaaaa", b"hll1\x04"] {
            assert_eq!(HyperLogLog::from_bytes(data).unwrap_err().to_string(), "invalid sketch");
        }
        let mut raw = HyperLogLog::new(4).unwrap().to_bytes();
        assert_eq!(raw.len(), 21);
        for p in [3, 5, 19] {
            raw[4] = p;
            assert_eq!(
                HyperLogLog::from_bytes(&raw).unwrap_err().to_string(),
                "invalid sketch size"
            );
        }
        raw[4] = 4;
        raw[20] = 61;
        HyperLogLog::from_bytes(&raw).unwrap();
        raw[20] = 62;
        assert_eq!(
            HyperLogLog::from_bytes(&raw).unwrap_err().to_string(),
            "invalid register"
        );
    }

    #[test]
    fn known_cardinalities() {
        for n in [0, 1, 10, 1000, 20000, 200000] {
            let mut h = HyperLogLog::new(14).unwrap();
            for i in 0..n {
                h.add(&key(i));
            }
            within(&format!("single n={n}"), h.estimate(), n, 14);
        }
    }

    #[test]
    fn repeated_and_skewed_keys() {
        const DISTINCT: usize = 5000;
        let (mut once, mut skew) = (HyperLogLog::new(14).unwrap(), HyperLogLog::new(14).unwrap());
        for i in 0..DISTINCT {
            once.add(&key(i));
            skew.add(&key(i));
        }
        // Nine in ten land on ten hot keys; every key is still seen at least once.
        let mut numbers = Numbers(7);
        for _ in 0..200000 {
            if numbers.below(10) < 9 {
                skew.add(&key(numbers.below(10) as usize));
            } else {
                skew.add(&key(numbers.below(DISTINCT as u64) as usize));
            }
        }
        assert_eq!(once.to_bytes(), skew.to_bytes(), "repeating keys changed the sketch");
        within("skewed", skew.estimate(), DISTINCT, 14);
    }

    #[test]
    fn merged_workers() {
        // The ranges overlap by a third.
        const WORKERS: usize = 4;
        const PER: usize = 30000;
        const STRIDE: usize = 20000;
        let (mut merged, mut whole) = (HyperLogLog::new(14).unwrap(), HyperLogLog::new(14).unwrap());
        let mut seen = std::collections::BTreeSet::new();
        for w in 0..WORKERS {
            let mut h = HyperLogLog::new(14).unwrap();
            for i in w * STRIDE..w * STRIDE + PER {
                h.add(&key(i));
                whole.add(&key(i));
                seen.insert(i);
            }
            // Each worker goes through its bytes, as it would be sent.
            let back = HyperLogLog::from_bytes(&h.to_bytes()).unwrap();
            merged.merge(&back).unwrap();
        }
        assert_eq!(
            merged.to_bytes(),
            whole.to_bytes(),
            "merge of workers differs from one sketch fed everything"
        );
        within("merged", merged.estimate(), seen.len(), 14);
        let other = HyperLogLog::new(13).unwrap();
        assert_eq!(merged.merge(&other).unwrap_err().to_string(), "incompatible precision");
    }

    #[test]
    fn low_precision_bound() {
        let mut h = HyperLogLog::new(8).unwrap();
        for i in 0..50000 {
            h.add(&key(i));
        }
        within("p=8", h.estimate(), 50000, 8);
    }

    #[test]
    fn a_power_of_two_is_exact() {
        for v in 0..=61u8 {
            assert_eq!(two_to_minus(v), 2f64.powi(-i32::from(v)), "{v}");
        }
    }
}
