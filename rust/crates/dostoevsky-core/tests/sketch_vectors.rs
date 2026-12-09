//! The sketches against Go's: every line of `rust/testdata/sketch-go.txt` is one sketch that was fed and what Go
//! answered. `rust/testdata/sketch_vectors.go` writes the file and says what a line holds.

use dostoevsky_core::sketch::{HotTopics, HyperLogLog, LatencyHistogram};
use dostoevsky_format::sha256;

fn rows() -> impl Iterator<Item = Vec<&'static str>> {
    include_str!("../../../testdata/sketch-go.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.split(' ').collect())
}

fn number<T: std::str::FromStr>(text: &str) -> T {
    text.parse().unwrap_or_else(|_| panic!("not a number: {text}"))
}

/// Whether a number is Go's, as far as Go wrote it. The last bits of a logarithm or a power differ between Go on
/// one processor and on another, and between Go and the system's library, so Go's number is written with ten
/// digits (`%.9e`), which puts it within five parts in ten thousand million of what Go computed. A number agrees
/// when it is within six such parts of what is written: the rounding of the tenth digit, and a little for the
/// last bits.
fn close(got: f64, go: &str) -> bool {
    let want: f64 = number(go);
    got == want || (got - want).abs() <= 6e-10 * want.abs()
}

fn filled(p: u8, from: usize, to: usize) -> HyperLogLog {
    let mut h = HyperLogLog::new(p).unwrap();
    for i in from..to {
        h.add(format!("key-{i}").as_bytes());
    }
    h
}

#[test]
fn hyper_log_log_is_gos() {
    let mut seen = [0; 3];
    for row in rows() {
        match row[0] {
            "hll" => {
                let h = filled(number(row[1]), 0, number(row[2]));
                assert_eq!(sha256::hex(&sha256::digest(&h.to_bytes())), row[3], "{row:?}");
                assert!(close(h.estimate(), row[4]), "{:?}: {}", &row[..3], h.estimate());
                assert_eq!(HyperLogLog::from_bytes(&h.to_bytes()).unwrap(), h);
                seen[0] += 1;
            }
            "hllraw" => {
                let h = filled(number(row[1]), 0, number(row[2]));
                let hex: String = h.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
                assert_eq!(hex, row[3], "{:?}", &row[..3]);
                seen[1] += 1;
            }
            "hllmerge" => {
                let (p, n, m): (u8, usize, usize) = (number(row[1]), number(row[2]), number(row[3]));
                let mut a = filled(p, 0, n);
                a.merge(&filled(p, n / 2, n / 2 + m)).unwrap();
                assert_eq!(sha256::hex(&sha256::digest(&a.to_bytes())), row[4], "{:?}", &row[..4]);
                assert!(close(a.estimate(), row[5]), "{:?}: {}", &row[..4], a.estimate());
                seen[2] += 1;
            }
            _ => {}
        }
    }
    assert_eq!(seen, [30, 12, 25]);
}

#[test]
fn bytes_that_are_no_sketch_are_refused_as_go_refuses_them() {
    let mut seen = [0; 2];
    for row in rows().filter(|row| row[0] == "hllbad") {
        let hex = row[1].trim_matches('-');
        let bytes: Vec<u8> = (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        let taken = HyperLogLog::from_bytes(&bytes).is_ok();
        assert_eq!(if taken { "ok" } else { "refused" }, row[2], "{hex}");
        seen[usize::from(taken)] += 1;
    }
    // Nine refused and three taken.
    assert_eq!(seen, [9, 3]);
}

fn observed(seed: u64, n: usize) -> LatencyHistogram {
    let mut h = LatencyHistogram::new();
    let mut x = seed;
    for i in 0..n {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let mut d = ((x >> 1) >> (x >> 58)) as i64;
        if i % 17 == 16 {
            d = -d - 1;
        }
        assert_eq!(h.observe(d), d >= 0);
    }
    h
}

fn uppers(h: &LatencyHistogram) -> String {
    (-1..=101)
        .map(|p| h.percentile_upper(p).map_or("none".to_string(), |d| d.to_string()))
        .collect::<Vec<_>>()
        .join(",")
}

#[test]
fn the_latency_histogram_is_gos() {
    let mut seen = [0; 2];
    for row in rows() {
        match row[0] {
            "lat" => {
                let h = observed(number(row[1]), number(row[2]));
                assert_eq!(h.count().to_string(), row[3], "{:?}", &row[..3]);
                assert_eq!(uppers(&h), row[4], "{:?}", &row[..3]);
                seen[0] += 1;
            }
            "latmerge" => {
                let mut a = observed(number(row[1]), number(row[2]));
                assert!(a.merge(&observed(number(row[3]), number(row[4]))));
                assert_eq!(a.count().to_string(), row[5], "{:?}", &row[..5]);
                assert_eq!(uppers(&a), row[6], "{:?}", &row[..5]);
                seen[1] += 1;
            }
            _ => {}
        }
    }
    assert_eq!(seen, [10, 4]);
}

#[test]
fn a_full_histogram_refuses_as_go_s_does() {
    let mut seen = 0;
    for row in rows().filter(|row| row[0] == "latfull") {
        let mut one = LatencyHistogram::new();
        assert!(one.observe(1000));
        let (mut full, mut power) = (one.clone(), one.clone());
        for _ in 1..64 {
            let double = power.clone();
            assert!(power.merge(&double) && full.merge(&power));
        }
        assert_eq!(full.count().to_string(), row[1]);
        let took = [full.observe(1), full.merge(&one), full.merge(&LatencyHistogram::new())];
        assert_eq!(took.map(|t| t.to_string()), [row[2], row[3], row[4]]);
        assert_eq!(uppers(&full), row[5]);
        seen += 1;
    }
    assert_eq!(seen, 1);
}

/// Feeds a bucket the events of a row and gives what `observe` returned for each.
fn fed(width: &str, half_life: &str, events: &str) -> (HotTopics, String) {
    let mut h = HotTopics::new(1, number(width), number(half_life)).unwrap();
    let taken = events
        .split(';')
        .map(|event| {
            let (name, at) = event.rsplit_once('@').unwrap();
            if h.observe(name, number(at)) {
                '1'
            } else {
                '0'
            }
        })
        .collect();
    (h, taken)
}

/// The names and scores of a ranking as a row holds it.
fn ranking(text: &'static str) -> Vec<(&'static str, &'static str)> {
    text.split(';')
        .filter(|t| !t.is_empty())
        .map(|t| t.rsplit_once('=').unwrap())
        .collect()
}

/// Fewer asked than the bucket holds, names of more than one byte, and scores that are the same to the bit.
#[test]
fn a_ranking_shorter_than_the_bucket_is_gos() {
    let mut seen = 0;
    let mut left_out = 0;
    for row in rows().filter(|row| row[0] == "hotk") {
        let (h, taken) = fed(row[1], row[2], row[3]);
        assert_eq!(taken, row[4], "run {seen}");
        let k: usize = number(row[6]);
        let top = h.top(k, number(row[5]));
        let want = ranking(row[7]);
        let names: Vec<&str> = top.iter().map(|t| t.topic.as_str()).collect();
        assert_eq!(names, want.iter().map(|w| w.0).collect::<Vec<_>>(), "run {seen}");
        for (got, (name, score)) in top.iter().zip(&want) {
            assert!(
                close(got.score, score),
                "run {seen}: {name} is {}, not {score}",
                got.score
            );
        }
        left_out += usize::from(h.top(4, number(row[5])).len() > k);
        seen += 1;
    }
    assert_eq!(seen, 52);
    // Most of the rows ask for fewer than there are.
    assert!(left_out >= 30, "{left_out}");
}

/// Where two names have one score but for the last bit of a power, either may have left the bucket: Go on one
/// processor and Go on another need not agree on which, and neither need this. Everything else is Go's.
#[test]
fn a_near_tie_leaves_one_of_two_names() {
    let mut seen = 0;
    for row in rows().filter(|row| row[0] == "hottie") {
        let (h, taken) = fed(row[1], row[2], row[3]);
        assert!(taken.chars().all(|t| t == '1'), "run {seen}");
        let tied: Vec<&str> = row[5].split(',').collect();
        let top = h.top(10, number(row[4]));
        let want = ranking(row[6]);
        assert_eq!(top.len(), want.len(), "run {seen}: {top:?}");
        for (got, (name, score)) in top.iter().zip(&want) {
            let either = tied.contains(&got.topic.as_str()) && tied.contains(name);
            assert!(got.topic == *name || either, "run {seen}: {} for {name}", got.topic);
            assert!(
                close(got.score, score),
                "run {seen}: {name} is {}, not {score}",
                got.score
            );
        }
        // One of the two is there and the other is not.
        assert_eq!(
            top.iter().filter(|t| tied.contains(&t.topic.as_str())).count(),
            1,
            "run {seen}"
        );
        seen += 1;
    }
    assert_eq!(seen, 12);
}

#[test]
fn hot_topics_are_gos() {
    let mut seen = 0;
    for row in rows().filter(|row| row[0] == "hot") {
        let mut h = HotTopics::new(1, number(row[1]), number(row[2])).unwrap();
        let taken: String = row[3]
            .split(';')
            .map(|event| {
                let (name, at) = event.rsplit_once('@').unwrap();
                if h.observe(name, number(at)) {
                    '1'
                } else {
                    '0'
                }
            })
            .collect();
        assert_eq!(taken, row[4], "run {seen}");
        let top = h.top(10, number(row[5]));
        let want: Vec<(&str, &str)> = row[6]
            .split(';')
            .filter(|t| !t.is_empty())
            .map(|t| t.rsplit_once('=').unwrap())
            .collect();
        let names: Vec<&str> = top.iter().map(|t| t.topic.as_str()).collect();
        assert_eq!(
            names,
            want.iter().map(|w| w.0).collect::<Vec<_>>(),
            "run {seen}: {top:?}"
        );
        for (got, (name, score)) in top.iter().zip(&want) {
            assert!(
                close(got.score, score),
                "run {seen}: {name} is {} and Go's is {score}",
                got.score
            );
        }
        seen += 1;
    }
    assert_eq!(seen, 120);
}
