//! What the addon computes without Node.

use dostoevsky_core::entry::Record;

/// A record's time as nanoseconds since the Unix epoch. Go's `UnixNano` wraps for a time it cannot hold, and so
/// does this: the conformance driver reports the same number.
pub fn unix_nanos(r: &Record) -> i64 {
    r.time
        .seconds
        .wrapping_mul(1_000_000_000)
        .wrapping_add(i64::from(r.time.nanoseconds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dostoevsky_core::entry::Record;

    fn at(seconds: i64, nanoseconds: u32) -> Record {
        let mut r = Record::default();
        r.time.seconds = seconds;
        r.time.nanoseconds = nanoseconds;
        r
    }

    #[test]
    fn a_time_is_its_nanoseconds() {
        assert_eq!(unix_nanos(&at(1_790_000_000, 1_500)), 1_790_000_000_000_001_500);
        assert_eq!(unix_nanos(&at(0, 0)), 0);
        assert_eq!(unix_nanos(&at(-1, 999_999_999)), -1);
    }

    #[test]
    fn a_time_too_far_wraps_as_go_does() {
        // Go's zero time, the first instant of year 1: UnixNano of it is not defined and wraps.
        let zero = Record::default();
        let expected = zero.time.seconds.wrapping_mul(1_000_000_000);
        assert_eq!(
            unix_nanos(&zero),
            expected.wrapping_add(i64::from(zero.time.nanoseconds))
        );
        assert_eq!(unix_nanos(&at(i64::MAX, 0)), i64::MAX.wrapping_mul(1_000_000_000));
    }
}
