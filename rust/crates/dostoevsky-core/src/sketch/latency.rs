//! Mirrors `sketch/latency.go`. Row 13 of the port.

/// Summarizes durations that are not negative in 960 fixed buckets. A new one is empty. Go's
/// `LatencyHistogram`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatencyHistogram {
    buckets: [u64; 960],
    count: u64,
}

impl Default for LatencyHistogram {
    fn default() -> LatencyHistogram {
        LatencyHistogram {
            buckets: [0; 960],
            count: 0,
        }
    }
}

impl LatencyHistogram {
    pub fn new() -> LatencyHistogram {
        LatencyHistogram::default()
    }

    /// Adds a sample, in nanoseconds. `false` for a negative duration or a full counter. Go's `Observe`.
    pub fn observe(&mut self, nanos: i64) -> bool {
        if nanos < 0 || self.count == u64::MAX {
            return false;
        }
        let n = nanos as u64;
        // Go's `bits.Len64`.
        let len = 64 - n.leading_zeros();
        let shift = len.saturating_sub(5);
        let index = 16 * shift as usize + (n >> shift) as usize;
        self.buckets[index] += 1;
        self.count += 1;
        true
    }

    /// The exact number of samples. Go's `Count`.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// Adds every sample of `other`. A count that would overflow leaves this one unchanged and gives `false`.
    /// Go's `Merge`, which also refuses no histogram at all.
    pub fn merge(&mut self, other: &LatencyHistogram) -> bool {
        if other.count > u64::MAX - self.count {
            return false;
        }
        for (mine, theirs) in self.buckets.iter_mut().zip(&other.buckets) {
            *mine = mine.wrapping_add(*theirs);
        }
        self.count += other.count;
        true
    }

    /// The upper bound, in nanoseconds, of the percentile by nearest rank. The bound is exact through 31 ns and
    /// exceeds a positive sample by less than 6.25%. `None` for an empty histogram and for a percentile outside
    /// 1 to 100. Go's `PercentileUpper`.
    pub fn percentile_upper(&self, p: i64) -> Option<i64> {
        if self.count == 0 || !(1..=100).contains(&p) {
            return None;
        }
        let percent = p as u64;
        let mut rank = self.count / 100 * percent + (self.count % 100 * percent).div_ceil(100);
        for (i, &n) in self.buckets.iter().enumerate() {
            if rank <= n {
                if i < 16 {
                    return Some(i as i64);
                }
                let shift = i / 16 - 1;
                return Some((((17 + i % 16) as u64) << shift).wrapping_sub(1) as i64);
            }
            rank -= n;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    //! Go's `latency_test.go` and the histogram tests of `accuracy_test.go`.
    use super::*;
    use crate::sketch::hll::tests::Numbers;

    fn check_bound(h: &LatencyHistogram, p: i64, want: i64) {
        let got = h.percentile_upper(p).unwrap_or_else(|| panic!("p{p}: no answer"));
        assert!(
            got >= want && !(got > want && got - want > (want - 1) / 16),
            "p{p} exact {want} upper {got}"
        );
    }

    #[test]
    fn bounds_and_merge() {
        let mut samples = vec![0, 0, 1, i64::MAX];
        for shift in 0..=58 {
            for mantissa in 16..32i64 {
                let start = mantissa << shift;
                samples.extend([start - 1, start, start + 1]);
            }
        }
        let (mut a, mut b) = (LatencyHistogram::new(), LatencyHistogram::new());
        for (i, &d) in samples.iter().enumerate() {
            let mut single = LatencyHistogram::new();
            assert!(single.observe(d));
            check_bound(&single, 100, d);
            assert!(if i % 2 == 0 { a.observe(d) } else { b.observe(d) });
        }
        assert!(a.merge(&b) && a.count() == samples.len() as u64, "merged count");
        samples.sort_unstable();
        for p in 1..=100usize {
            check_bound(&a, p as i64, samples[(p * samples.len() - 1) / 100]);
        }
    }

    #[test]
    fn limits() {
        let mut h = LatencyHistogram::new();
        assert!(h.percentile_upper(95).is_none() && !h.observe(-1), "invalid input");
        h.buckets[1] = u64::MAX;
        h.count = u64::MAX;
        let same = h.clone();
        assert!(!h.observe(1) && !h.merge(&same), "overflow");
        assert_eq!(h, same);
        for p in [0, 101] {
            assert!(h.percentile_upper(p).is_none(), "{p}");
        }
        check_bound(&h, 99, 1);
    }

    /// The percentile by nearest rank on sorted samples.
    fn exact_nearest_rank(sorted: &[i64], p: usize) -> i64 {
        sorted[(sorted.len() * p).div_ceil(100) - 1]
    }

    fn check_against_exact(label: &str, samples: &[i64]) {
        let mut h = LatencyHistogram::new();
        for &s in samples {
            assert!(h.observe(s), "{label}: sample {s} rejected");
        }
        assert_eq!(h.count(), samples.len() as u64, "{label}");
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        for p in [1, 50, 90, 95, 99, 100] {
            let want = exact_nearest_rank(&sorted, p);
            let got = h
                .percentile_upper(p as i64)
                .unwrap_or_else(|| panic!("{label} p{p}: no answer"));
            assert!(got >= want, "{label} p{p}: upper bound {got} is below exact {want}");
            if want < 32 {
                assert_eq!(got, want, "{label} p{p}: not exact");
            } else {
                assert!(
                    ((got - want) as u64) * 16 < want as u64,
                    "{label} p{p}: {got} exceeds {want} by 6.25% or more"
                );
            }
        }
    }

    #[test]
    fn zero_and_empty() {
        let mut h = LatencyHistogram::new();
        assert!(h.percentile_upper(95).is_none(), "empty histogram answered");
        check_against_exact("all zero", &[0; 100]);
        check_against_exact("single", &[1_000_000]);
        for p in [0, 101, -1] {
            h.observe(1);
            assert!(h.percentile_upper(p).is_none(), "percentile {p} accepted");
        }
    }

    #[test]
    fn bucket_boundaries() {
        let mut samples: Vec<i64> = vec![0, 1, 15, 16, 17, 31, 32, 33, 63, 64, 65];
        for k in 5..62 {
            let base = 1i64 << k;
            samples.extend([base - 1, base, base + 1, base + base / 16 - 1, base + base / 16]);
        }
        check_against_exact("boundaries", &samples);
        for &s in &samples {
            check_against_exact(&format!("only {s}"), &[s]);
        }
        let mut h = LatencyHistogram::new();
        assert!(h.observe(i64::MAX), "largest duration rejected");
        assert_eq!(h.percentile_upper(100), Some(i64::MAX));
        assert!(!h.observe(-1) && h.count() == 1, "negative sample counted");
    }

    #[test]
    fn long_tail() {
        let mut numbers = Numbers(11);
        let mut samples = Vec::new();
        for _ in 0..989 {
            samples.push((800 + numbers.below(4200) as i64) * 1_000);
        }
        // 1.1% lie far out: the 99th percentile must reach the tail, and the 95th must not.
        for _ in 0..11 {
            samples.push((1 + numbers.below(3600) as i64) * 1_000_000_000);
        }
        check_against_exact("long tail", &samples);
        let mut h = LatencyHistogram::new();
        for &s in &samples {
            h.observe(s);
        }
        let (p95, p99) = (h.percentile_upper(95).unwrap(), h.percentile_upper(99).unwrap());
        assert!(
            p95 <= 6_000_000 && p99 >= 1_000_000_000,
            "tail not separated: {p95} {p99}"
        );
    }

    #[test]
    fn merged_counts_every_batch() {
        let mut numbers = Numbers(3);
        let mut merged = LatencyHistogram::new();
        let mut all = Vec::new();
        let mut total = 0;
        for c in [7, 11, 13, 0, 1000] {
            let mut w = LatencyHistogram::new();
            for _ in 0..c {
                let d = numbers.below(50_000_000) as i64;
                w.observe(d);
                all.push(d);
            }
            assert!(merged.merge(&w), "merge refused");
            total += c;
        }
        assert!(merged.count() == total as u64 && total == all.len());
        check_against_exact("merged workers", &all);
    }
}
