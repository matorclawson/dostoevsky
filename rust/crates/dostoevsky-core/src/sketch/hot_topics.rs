//! Mirrors `sketch/hot_topics.go`. Row 13 of the port.

use super::Error;
use std::cmp::Ordering;
use std::collections::hash_map::RandomState;
use std::collections::BinaryHeap;
use std::hash::BuildHasher;

/// Tracks approximate event activity with a fixed number of four-way buckets. Go's `HotTopics`.
#[derive(Debug, Clone)]
pub struct HotTopics {
    /// Go's `maphash.Seed`: a hash keyed for this sketch alone, so that names cannot be chosen to meet in one
    /// bucket. Which names share a bucket therefore differs from sketch to sketch, as in Go.
    seed: RandomState,
    half_life: f64,
    width: usize,
    buckets: Vec<Bucket>,
    names: Vec<u8>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Activity {
    score: f64,
    at: i64,
}

#[derive(Debug, Clone, Copy, Default)]
struct Slot {
    activity: Activity,
    length: usize,
}

#[derive(Debug, Clone, Copy, Default)]
struct Pending {
    activity: Activity,
    hash: u64,
}

#[derive(Debug, Clone, Default)]
struct Bucket {
    slots: [Slot; 4],
    /// A bounded probation area remembers hashes only until a repeat earns admission.
    pending: [Pending; 4],
    next: u8,
}

/// A topic and its approximate count of events, decayed exponentially. Go's `TopicScore`.
#[derive(Debug, Clone, PartialEq)]
pub struct TopicScore {
    pub topic: String,
    pub score: f64,
}

impl HotTopics {
    /// Reserves four resident names for each bucket, each of at most `max_name_bytes`. The names and the
    /// buckets are allocated once. A longer name is passed over. The half-life is in nanoseconds. Go's
    /// `NewHotTopics`.
    pub fn new(buckets: usize, max_name_bytes: usize, half_life: i64) -> Result<HotTopics, Error> {
        if !(1..=1 << 20).contains(&buckets)
            || !(1..=4096).contains(&max_name_bytes)
            || buckets > isize::MAX as usize / 4 / max_name_bytes
            || half_life <= 0
        {
            return Err(Error("invalid hot-topic dimensions or half-life"));
        }
        Ok(HotTopics {
            seed: RandomState::new(),
            half_life: half_life as f64,
            width: max_name_bytes,
            buckets: vec![Bucket::default(); buckets],
            names: vec![0; buckets * 4 * max_name_bytes],
        })
    }

    fn value(&self, a: Activity, now: i64) -> f64 {
        if a.score == 0.0 || now <= a.at {
            return a.score;
        }
        a.score * (-((now as u64).wrapping_sub(a.at as u64) as f64) / self.half_life).exp2()
    }

    fn add(&self, mut a: Activity, now: i64) -> Activity {
        if a.score != 0.0 && now < a.at {
            a.score += self.value(Activity { score: 1.0, at: now }, a.at);
            return a;
        }
        Activity {
            score: self.value(a, now) + 1.0,
            at: now,
        }
    }

    fn name(&self, bucket: usize, slot: usize) -> &[u8] {
        let offset = (bucket * 4 + slot) * self.width;
        &self.names[offset..offset + self.width]
    }

    /// Records one event at an instant in nanoseconds. `false` means the name is empty or longer than the limit.
    /// `true` includes events handled in the probation area. Go's `Observe`.
    pub fn observe(&mut self, topic: &str, at: i64) -> bool {
        let topic = topic.as_bytes();
        if topic.is_empty() || topic.len() > self.width {
            return false;
        }
        let now = at;
        let hash = self.seed.hash_one(topic);
        let index = (hash % self.buckets.len() as u64) as usize;
        let mut victim = None;
        for i in 0..4 {
            let s = self.buckets[index].slots[i];
            if s.length == 0 {
                victim = Some(i);
                continue;
            }
            if s.length == topic.len() && &self.name(index, i)[..s.length] == topic {
                self.buckets[index].slots[i].activity = self.add(s.activity, now);
                return true;
            }
        }
        let mut candidate = Activity { score: 1.0, at: now };
        let victim = match victim {
            Some(free) => free,
            None => {
                let b = &self.buckets[index];
                let Some(pending) = b.pending.iter().position(|p| p.activity.score != 0.0 && p.hash == hash) else {
                    let b = &mut self.buckets[index];
                    let p = &mut b.pending[usize::from(b.next % 4)];
                    b.next = b.next.wrapping_add(1);
                    p.hash = hash;
                    p.activity = candidate;
                    return true;
                };
                let tried = self.add(b.pending[pending].activity, now);
                let when = b.slots.iter().fold(tried.at, |when, s| when.max(s.activity.at));
                let mut victim = 0;
                let mut least = self.value(b.slots[0].activity, when);
                for i in 1..4 {
                    let score = self.value(b.slots[i].activity, when);
                    if score < least {
                        victim = i;
                        least = score;
                    }
                }
                let earned = self.value(tried, when) > least;
                let p = &mut self.buckets[index].pending[pending];
                p.activity = tried;
                if !earned {
                    return true;
                }
                candidate = tried;
                p.activity.score = 0.0;
                victim
            }
        };
        self.buckets[index].slots[victim] = Slot {
            activity: candidate,
            length: topic.len(),
        };
        let offset = (index * 4 + victim) * self.width;
        self.names[offset..offset + topic.len()].copy_from_slice(topic);
        true
    }

    /// Up to `k` resident topics ordered by score, then by name. Ask at or after the latest event for a ranking
    /// at one time. It uses scratch space for `k` entries and copies only the names it returns. Go's `Top`,
    /// which gives nothing for a `k` that is not positive.
    pub fn top(&self, k: usize, at: i64) -> Vec<TopicScore> {
        let k = k.min(4 * self.buckets.len());
        if k == 0 {
            return Vec::new();
        }
        // The heap's greatest is the last of the ranking so far, which a better entry replaces.
        let mut q: BinaryHeap<Ranked<'_>> = BinaryHeap::with_capacity(k);
        for (b, bucket) in self.buckets.iter().enumerate() {
            for (i, s) in bucket.slots.iter().enumerate() {
                if s.length == 0 {
                    continue;
                }
                let entry = Ranked {
                    name: &self.name(b, i)[..s.length],
                    score: self.value(s.activity, at),
                };
                if q.len() < k {
                    q.push(entry);
                } else if let Some(mut last) = q.peek_mut() {
                    if entry < *last {
                        *last = entry;
                    }
                }
            }
        }
        q.into_sorted_vec()
            .into_iter()
            .map(|e| TopicScore {
                // A name is the bytes of a `str` that was observed whole.
                topic: String::from_utf8_lossy(e.name).into_owned(),
                score: e.score,
            })
            .collect()
    }
}

/// A view into the names for the length of a query. Go's `rankedTopic`, ordered by Go's `rankOrder`: the higher
/// score first, then the name.
#[derive(Debug, Clone, Copy)]
struct Ranked<'a> {
    name: &'a [u8],
    score: f64,
}

/// Go's `cmp.Compare` for two floats: a value that is no number is below every number and equal to itself.
fn compare(x: f64, y: f64) -> Ordering {
    match (x.is_nan(), y.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => x.partial_cmp(&y).expect("two numbers"),
    }
}

impl Ord for Ranked<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        compare(other.score, self.score).then_with(|| self.name.cmp(other.name))
    }
}

impl PartialOrd for Ranked<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Ranked<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Ranked<'_> {}

#[cfg(test)]
mod tests {
    //! Go's `hot_topics_test.go`.
    use super::*;
    use std::collections::BTreeMap;

    const SECOND: i64 = 1_000_000_000;

    #[test]
    fn hot_topics() {
        let mut h = HotTopics::new(1, 4, SECOND).unwrap();
        let now = 5 * SECOND;
        for s in ["a", "b", "c", "d", "e", "e"] {
            h.observe(s, now);
        }
        h.observe("e", now - SECOND);
        let got = h.top(1, now + SECOND);
        assert!(
            got.len() == 1 && got[0].topic == "e" && (got[0].score - 1.25).abs() <= 1e-9,
            "{got:?}"
        );
        assert!(
            h.top(10, now).len() == 4 && !h.observe("large", now) && !h.observe("", now),
            "bounds"
        );
        assert!(h.top(0, now).is_empty());
    }

    #[test]
    fn dimensions_are_checked() {
        for (buckets, width, half_life) in [
            (0, 4, 1),
            ((1 << 20) + 1, 4, 1),
            (1, 0, 1),
            (1, 4097, 1),
            (1, 4, 0),
            (1, 4, -1),
        ] {
            assert_eq!(
                HotTopics::new(buckets, width, half_life).unwrap_err().to_string(),
                "invalid hot-topic dimensions or half-life"
            );
        }
        HotTopics::new(2, 4096, 1).unwrap();
    }

    #[test]
    fn recall() {
        let mut h = HotTopics::new(128, 24, 100_000_000).unwrap();
        let mut exact: BTreeMap<String, Activity> = BTreeMap::new();
        let mut now = 0i64;
        let mut hits = 0;
        for phase in 0..2 {
            for i in 0..50000 {
                now += 10_000;
                let key = if i % 2 == 0 {
                    format!("popular-{phase}-{}", (i / 2) % 10)
                } else {
                    format!("cold-{phase}-{i}")
                };
                h.observe(&key, now);
                let was = exact.get(&key).copied().unwrap_or_default();
                exact.insert(key, h.add(was, now));
            }
            let mut oracle: Vec<(String, f64)> = exact.iter().map(|(k, v)| (k.clone(), h.value(*v, now))).collect();
            oracle.sort_by(|a, b| compare(b.1, a.1));
            let want: Vec<&String> = oracle[..10].iter().map(|(k, _)| k).collect();
            hits += h.top(10, now).iter().filter(|v| want.contains(&&v.topic)).count();
        }
        // Go's test only reports the number. The ten popular names of a phase are each seen 2,500 times, and a
        // cold name once: a sketch that kept fewer than half of them would not be this one.
        assert!(hits >= 10, "top-10 across two phases: {hits}/20");
    }

    #[test]
    fn a_million_names() {
        let mut h = HotTopics::new(128, 24, SECOND).unwrap();
        let mut now = 0i64;
        for i in 0..1_000_000 {
            now += 60_000;
            h.observe(&format!("cold-{i}"), now);
            if i % 10 == 0 {
                h.observe("regular", now);
            }
        }
        let got = h.top(1, now);
        assert!(got.len() == 1 && got[0].topic == "regular", "{got:?}");
    }

    #[test]
    fn the_ranking_is_by_score_and_then_by_name() {
        let mut h = HotTopics::new(1, 8, SECOND).unwrap();
        for (topic, times) in [("b", 2), ("a", 2), ("c", 3), ("d", 1)] {
            for _ in 0..times {
                h.observe(topic, 7);
            }
        }
        let names = |k| h.top(k, 7).into_iter().map(|t| t.topic).collect::<Vec<_>>();
        assert_eq!(names(4), ["c", "a", "b", "d"]);
        assert_eq!(names(3), ["c", "a", "b"]);
        assert_eq!(names(2), ["c", "a"]);
        assert_eq!(names(1), ["c"]);
        assert_eq!(compare(f64::NAN, 1.0), Ordering::Less);
        assert_eq!(compare(1.0, f64::NAN), Ordering::Greater);
        assert_eq!(compare(f64::NAN, f64::NAN), Ordering::Equal);
        assert_eq!(compare(-0.0, 0.0), Ordering::Equal);
    }
}
