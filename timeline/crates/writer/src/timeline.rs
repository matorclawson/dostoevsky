// Standalone encrypted export from a trusted v4 inventory or JSON document.
use serde_json::{json, to_vec, Value as V};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
#[path = "gotime.rs"]
mod gotime;
use gotime::Instant as OffsetDateTime;
use unicode_normalization::UnicodeNormalization;
type Result<T> = io::Result<T>;
fn err(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
fn proof_error(code: &str, field: &str, origin: &V) -> io::Error {
    err(&format!("{code} {}", json!({"field":field,"origin":origin})))
}
fn req(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(err("invalid or oversized timeline field"))
    }
}
// serde_json rounds an integer beyond i64/u64 to f64, and a tiny non-zero number to zero, without
// an error, so refuse both.
// Call only on text that has already parsed as JSON.
fn exact_numbers(json: &[u8]) -> Result<()> {
    let mut i = 0;
    while i < json.len() {
        match json[i] {
            b'"' => {
                i += 1;
                while json[i] != b'"' {
                    i += if json[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                while i < json.len() && matches!(json[i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    i += 1;
                }
                let t = std::str::from_utf8(&json[start..i]).map_err(|_| err("invalid number"))?;
                if !t.contains(['.', 'e', 'E']) {
                    if t.parse::<i64>().is_err() && t.parse::<u64>().is_err() {
                        return Err(err("integer outside -2^63..2^64-1"));
                    }
                } else if t.parse::<f64>() == Ok(0.0)
                    && t.split(['e', 'E']).next().is_some_and(|m| m.contains(|c| matches!(c, '1'..='9')))
                {
                    return Err(err("number underflows to zero"));
                }
            }
            _ => i += 1,
        }
    }
    Ok(())
}
// Run only after JSON has parsed successfully. Compare decoded object keys so escaped
// spellings cannot hide a duplicate. Do not print key names or values.
fn unique_keys(json: &[u8]) -> Result<()> {
    let mut stack: Vec<Option<HashSet<String>>> = Vec::new();
    let mut i = 0;
    while i < json.len() {
        match json[i] {
            b'{' => stack.push(Some(HashSet::new())),
            b'[' => stack.push(None),
            b'}' | b']' => { stack.pop(); },
            b'"' => {
                let start = i;
                i += 1;
                while json[i] != b'"' {
                    i += if json[i] == b'\\' { 2 } else { 1 };
                }
                let end = i + 1;
                let mut next = end;
                while next < json.len() && json[next].is_ascii_whitespace() { next += 1; }
                if json.get(next) == Some(&b':') {
                    let key: String = serde_json::from_slice(&json[start..end])?;
                    let keys = stack.last_mut().and_then(Option::as_mut).ok_or(err("invalid object"))?;
                    if !keys.insert(key) { return Err(err("duplicate JSON object key")); }
                }
            }
            _ => {}
        }
        i += 1;
    }
    Ok(())
}
fn parse(json: &[u8]) -> Result<V> {
    let v = serde_json::from_slice(json)?;
    exact_numbers(json)?;
    unique_keys(json)?;
    Ok(v)
}
fn strv(v: &V) -> Result<&str> {
    v.as_str().ok_or(err("missing string"))
}
fn list(v: &V) -> Result<&[V]> {
    if v.is_null() {
        Ok(&[])
    } else {
        v.as_array().map(Vec::as_slice).ok_or(err("missing array"))
    }
}
fn stamp(v: &V) -> Result<OffsetDateTime> {
    let mut t = strv(v)?.to_owned();
    if t.is_ascii() && matches!(t.as_bytes().get(16), Some(b'Z' | b'+' | b'-')) {
        t.insert_str(16, ":00")
    }
    gotime::parse_rfc3339(t.as_bytes()).ok_or_else(|| err("expected RFC3339 date"))
}
fn proof_stamp(v: &V) -> Result<OffsetDateTime> {
    let s = strv(v)?;
    let b = s.as_bytes();
    let valid_prefix = b.len() >= 17 && b.get(0..4) != Some(b"0000")
        && [0,1,2,3,5,6,8,9,11,12,14,15].iter().all(|&i| b[i].is_ascii_digit())
        && b[4] == b'-' && b[7] == b'-' && b[10] == b'T' && b[13] == b':';
    if !valid_prefix { return Err(err("invalid proof timestamp")); }
    let mut i = 16;
    if b.get(i) == Some(&b':') {
        i += 1;
        if !b.get(i..i+2).is_some_and(|x| x.iter().all(u8::is_ascii_digit)) { return Err(err("invalid proof timestamp")); }
        i += 2;
        if matches!(b.get(i), Some(b'.' | b',')) {
            i += 1;
            let start = i;
            while b.get(i).is_some_and(u8::is_ascii_digit) { i += 1; }
            if i == start { return Err(err("invalid proof timestamp")); }
        }
    }
    let zone = &b[i..];
    let valid_zone = zone == b"Z" || (zone.len() == 6 && matches!(zone[0], b'+' | b'-') && zone[3] == b':'
        && [1,2,4,5].iter().all(|&j| zone[j].is_ascii_digit())
        && (zone[1]-b'0')*10+zone[2]-b'0' < 24 && (zone[4]-b'0')*10+zone[5]-b'0' < 60);
    if !valid_zone { return Err(err("invalid proof timestamp")); }
    let t = stamp(v)?;
    if !(0..99999999999).contains(&t.seconds) { return Err(err("proof time outside archive range")); }
    Ok(t)
}
fn int(v: &V) -> Result<i64> {
    v.as_i64().ok_or(err("missing integer"))
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|c| format!("{c:02x}")).collect()
}
fn random<const N: usize>() -> Result<[u8; N]> {
    let mut x = [0; N];
    aws_lc_rs::rand::fill(&mut x).map_err(|_| err("randomness unavailable"))?;
    Ok(x)
}
#[path = "storage.rs"]
mod storage;
use storage::{Arena, Spill};
#[derive(Default)]
struct Pages {
    count: usize,
    spill: Option<Spill>,
    index: BTreeMap<String, V>,
    post: Arena,
    dl: u64,
    n: u64,
}
fn groups(rows: Vec<V>) -> Result<Vec<Vec<V>>> {
    let mut groups = vec![];
    let mut buf = vec![];
    let mut size = 2;
    for item in rows {
        let len = to_vec(&item)?.len() + 1;
        req(len <= 16328)?;
        if size + len > 16330 {
            groups.push(std::mem::take(&mut buf));
            size = 2
        }
        size += len;
        buf.push(item)
    }
    if !buf.is_empty() {
        groups.push(buf)
    }
    Ok(groups)
}
impl Pages {
    fn push(&mut self, s: u32, b: Vec<u8>) -> Result<u32> {
        let p = self.count;
        req(b.len() <= 16364 && p < u32::MAX as usize)?;
        if p > 0 {
            if self.spill.is_none() {
                self.spill = Some(Spill::new(&std::env::temp_dir())?);
            }
            let mut data = Vec::with_capacity(16388);
            data.extend(s.to_le_bytes());
            data.extend((b.len() as u32).to_le_bytes());
            data.extend(b);
            data.resize(16372, 0);
            self.spill.as_mut().unwrap().append(data)?;
        }
        self.count += 1;
        Ok(p as u32)
    }
    fn blob(&mut self, b: &[u8]) -> Result<V> {
        let off = self.count;
        for block in b.chunks(16364) {
            self.push(5, block.to_vec())?;
        }
        Ok(json!([off, self.count - off]))
    }
    fn tree(&mut self, rows: Vec<V>) -> Result<u32> {
        self.tree_at(rows, 0)
    }
    fn tree_at(&mut self, mut rows: Vec<V>, start: u32) -> Result<u32> {
        for depth in start..16 {
            let prev = rows.len();
            let mut next = vec![];
            for g in groups(rows)? {
                let p = self.push(2, to_vec(&json!([depth, g]))?)?;
                next.push(json!([g.last().unwrap()[0], p]))
            }
            if next.len() == 1 {
                return Ok(next[0][1].as_u64().unwrap() as u32);
            }
            req(!next.is_empty() && next.len() < prev)?;
            rows = next
        }
        Err(err("tree depth"))
    }
    fn text(&mut self, p: u32, j: u32, v: &V, kind: &str, lane: &str) -> Result<()> {
        let mut field = if kind == "card" {
            v.to_string()
        } else {
            v.as_object()
                .ok_or(err("expected object"))?
                .values()
                .filter_map(V::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        };
        field.push(' ');
        field.push_str(lane);
        field.push(' ');
        field.push_str(kind);
        let norm = field.nfkc().collect::<String>().to_lowercase();
        let mut tf = HashMap::new();
        let mut dl = 0u32;
        let mut add = |s: &str| {
            *tf.entry(s.to_owned()).or_insert(0u32) += 1;
            dl += 1
        };
        for t in norm
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
        {
            add(t)
        }
        if kind == "commit" {
            let sha = strv(&v["sha"])?;
            req(sha.is_ascii())?;
            if sha.len() > 9 {
                add(&sha[..7]);
                add(&sha[..9])
            }
        }
        self.n += 1;
        self.dl += dl as u64;
        for (t, f) in tf {
            self.post.push(&t, [p, j, f, dl])?
        }
        Ok(())
    }
    fn finish(&mut self) -> Result<u32> {
        let mut buf = Vec::new();
        let mut arena = std::mem::take(&mut self.post);
        let ids = arena.finish();
        let mut dense: Vec<_> = ids
            .iter()
            .map(|&i| (arena.name(i), arena.list(i)))
            .filter(|(name, r)| name.len() <= 128 && r.len() >= 8192)
            .collect();
        dense.sort_unstable_by_key(|(key, r)| (std::cmp::Reverse(r.len()), *key));
        let peers = dense
            .iter()
            .filter(|(name, _)| name.len() <= 48)
            .take(12)
            .copied()
            .collect::<Vec<_>>();
        dense.truncate(6);
        let mut leads = BTreeMap::new();
        let mut work = Vec::new();
        for &id in &ids {
            let name = arena.name(id);
            let packed = arena.list(id);
            if packed.len() < 1024 {
                continue;
            }
            work.clear();
            work.extend(packed.iter().map(|r| arena.expand(r)));
            let rows = &work;
            if rows.len() < 1024
                || rows
                    .iter()
                    .any(|r| r[1] > 255 || r[2] > 255 || r[3] > 65535)
            {
                continue;
            }
            let avg = self.dl as f64 / self.n as f64;
            let idf = libm::log(
                1.0 + (self.n as f64 - rows.len() as f64 + 0.5) / (rows.len() as f64 + 0.5),
            );
            let impact = |r: &[u32; 4]| {
                let tf = r[2] as f64;
                idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * r[3] as f64 / avg))
            };
            let mut order: Vec<usize> = (0..rows.len()).collect();
            let cmp = |&i: &usize, &j: &usize| {
                impact(&rows[j])
                    .total_cmp(&impact(&rows[i]))
                    .then(i.cmp(&j))
            };
            // At most 100 hits are requested. After 100 earlier identical
            // score inputs, the rest of that class cannot win any supported
            // covered query. Keep the full list authoritative for fallback.
            let scan = 8192.min(rows.len() - 1);
            order.select_nth_unstable_by(scan, cmp);
            order[..scan].sort_unstable_by(cmp);
            let mut page = Vec::with_capacity(14336);
            let mut seen = BTreeMap::<[u8; 9], usize>::new();
            let mut kept = if rows.len() <= 8192 {
                vec![false; rows.len()]
            } else {
                Vec::new()
            };
            let mut skipped = None;
            let mut cut = 0usize;
            while cut < scan && page.len() < 14336 {
                let [p, j, tf, dl] = rows[order[cut]];
                cut += 1;
                let mut sig = [0u8; 9];
                sig[0] = tf as u8;
                sig[1..3].copy_from_slice(&(dl as u16).to_le_bytes());
                for (channel, (_, list)) in dense.iter().enumerate() {
                    let f = list
                        .binary_search_by_key(&(p, j), |r| {
                            let x = arena.expand(r);
                            (x[0], x[1])
                        })
                        .map_or(0, |x| arena.expand(&list[x])[2]);
                    sig[3 + channel] = f.min(255) as u8;
                }
                let count = seen.entry(sig).or_default();
                if *count >= 100 {
                    skipped.get_or_insert(impact(&rows[order[cut - 1]]));
                    continue;
                }
                *count += 1;
                if !kept.is_empty() {
                    kept[order[cut - 1]] = true;
                }
                page.extend(p.to_le_bytes());
                page.push(j as u8);
                page.extend(sig);
            }
            let rest = rows[order[cut]];
            let first_rest = rows[*order[cut..].iter().min().unwrap()];
            let pos = self.push(5, page)?;
            let channel = dense.iter().position(|(k, _)| *k == name);
            let mut descriptor = json!([
                pos,
                impact(&rows[order[0]]),
                impact(&rest),
                first_rest[0],
                first_rest[1],
                channel,
                skipped.unwrap_or_else(|| impact(&rest))
            ]);
            if !kept.is_empty() {
                // Any unretained pivot row can only use these companion maxima.
                let first = rows[kept.iter().position(|v| !*v).unwrap()];
                let mut caps = vec![];
                for (peer, list) in &peers {
                    if *peer == name {
                        continue;
                    }
                    let idf = libm::log(
                        1.0 + (self.n as f64 - list.len() as f64 + 0.5) / (list.len() as f64 + 0.5),
                    );
                    let mut peak = 0.0_f64;
                    for (r, in_lead) in rows.iter().zip(&kept) {
                        if *in_lead {
                            continue;
                        }
                        if let Ok(idx) = list.binary_search_by_key(&(r[0], r[1]), |u| {
                            let x = arena.expand(u);
                            (x[0], x[1])
                        }) {
                            let f = arena.expand(&list[idx])[2] as f64;
                            peak = peak
                                .max(idf * f * 2.2 / (f + 1.2 * (0.25 + 0.75 * r[3] as f64 / avg)));
                        }
                    }
                    caps.push(json!([peer, peak]));
                }
                descriptor
                    .as_array_mut()
                    .unwrap()
                    .push(json!([first[0], first[1], caps]));
            }
            leads.insert(id, descriptor);
        }
        drop(dense);
        let mut summaries = vec![];
        let mut linked = vec![];
        for &id in &ids {
            let term = arena.name(id);
            work.clear();
            work.extend(arena.list(id).iter().map(|r| arena.expand(r)));
            let rows = &work;
            use sha2::Digest;
            let key = if term.len() > 1024 {
                format!("h{}", hex(&sha2::Sha256::digest(term.as_bytes())))
            } else {
                format!("t{term}")
            };
            if let Some(lead) = leads.remove(&id) {
                linked.push((key.clone(), lead));
            }
            req(rows.iter().all(|r| r[1] <= 65535))?;
            let wide = rows
                .iter()
                .any(|r| r[1] > 255 || r[2] > 255 || r[3] > 65535);
            if wide && buf.len() % 16 != 0 {
                buf.extend([0u8; 8]);
                if buf.len() == 16352 {
                    self.push(4, std::mem::take(&mut buf))?;
                }
            }
            let width = if wide { 16 } else { 8 };
            let mut loc = json!([self.count, buf.len(), rows.len(), width]);
            if rows.len() >= 256 {
                let mut summary = vec![];
                for block in rows.chunks(128) {
                    let a = block[0];
                    let z = *block.last().unwrap();
                    let avg = self.dl as f64 / self.n as f64;
                    let idf = libm::log(
                        1.0 + (self.n as f64 - rows.len() as f64 + 0.5) / (rows.len() as f64 + 0.5),
                    );
                    let peak = block
                        .iter()
                        .map(|r| {
                            let tf = r[2] as f64;
                            idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * r[3] as f64 / avg))
                        })
                        .fold(0.0_f64, f64::max);
                    for n in [a[0], a[1], z[0], z[1]] {
                        summary.extend(n.to_le_bytes())
                    }
                    summary.extend(peak.to_le_bytes());
                }
                summaries.push((key.clone(), summary))
            }
            if rows.len() < 256 && term.len() <= 1024 {
                arena.remember(id, self.count as u32, buf.len(), rows.len(), width);
            } else {
                arena.remember(id, 0, 0, 0, 0);
                req(self.index.insert(key, loc.take()).is_none())?;
            }
            for &[p, j, tf, dl] in rows {
                buf.extend(p.to_le_bytes());
                if wide {
                    for n in [j, tf, dl] {
                        buf.extend(n.to_le_bytes())
                    }
                } else {
                    buf.extend([j as u8, tf as u8]);
                    buf.extend((dl as u16).to_le_bytes())
                }
                if buf.len() == 16352 {
                    self.push(4, std::mem::take(&mut buf))?;
                }
            }
        }
        if !buf.is_empty() {
            self.push(4, buf)?;
        }
        let mut buf = vec![];
        for (k, b) in summaries {
            let loc = self.index.get_mut(&k).unwrap().as_array_mut().unwrap();
            loc.extend([json!(self.count), json!(buf.len())]);
            for item in b.chunks_exact(24) {
                buf.extend(item);
                if buf.len() == 16344 {
                    self.push(5, std::mem::take(&mut buf))?;
                }
            }
        }
        if !buf.is_empty() {
            self.push(5, buf)?;
        }
        for (key, value) in linked {
            self.index
                .get_mut(&key)
                .unwrap()
                .as_array_mut()
                .unwrap()
                .push(value);
        }
        // Emit leaves while consuming sorted entries. Retain only parent fences.
        let mut next = Vec::new();
        let mut group = Vec::new();
        let mut size = 2;
        let emit = |db: &mut Self, group: &mut Vec<V>, next: &mut Vec<V>| -> Result<()> {
            let page = db.push(2, to_vec(&(0, &*group))?)?;
            next.push(json!([group.last().unwrap()[0], page]));
            group.clear();
            Ok(())
        };
        drop(work);
        let mut small = ids
            .into_iter()
            .filter_map(|i| arena.locator(i))
            .map(|[id, p, o, n, w]| (format!("t{}", arena.name(id)), json!([p, o, n, w])))
            .peekable();
        let mut big = std::mem::take(&mut self.index).into_iter().peekable();
        loop {
            let (key, value) = match (small.peek(), big.peek()) {
                (None, None) => break,
                (Some(_), None) => small.next().unwrap(),
                (None, Some(_)) => big.next().unwrap(),
                (Some(a), Some(b)) => {
                    req(a.0 != b.0)?;
                    if a.0 < b.0 {
                        small.next().unwrap()
                    } else {
                        big.next().unwrap()
                    }
                }
            };
            let item = V::Array(vec![V::String(key), value]);
            let len = to_vec(&item)?.len() + 1;
            req(len <= 16328)?;
            if size + len > 16330 {
                emit(self, &mut group, &mut next)?;
                size = 2;
            }
            group.push(item);
            size += len;
        }
        if !group.is_empty() {
            emit(self, &mut group, &mut next)?;
        }
        if next.len() == 1 {
            return Ok(next[0][1].as_u64().unwrap() as u32);
        }
        self.tree_at(next, 1)
    }
}
fn export(
    x: V,
    out: &Path,
    master: [u8; 32],
    images: BTreeMap<String, Vec<u8>>,
    mut lines: BTreeMap<String, PathBuf>,
    mut repos: BTreeMap<String, GitLane>,
    origins: Vec<V>,
) -> Result<()> {
    let mut db = Pages::default();
    db.push(0, vec![])?;
    for (name, b) in images {
        let loc = db.blob(&b)?;
        db.index.insert(format!("i{name}"), loc);
    }
    let lanes = list(&x["lanes"])?;
    req(!lanes.is_empty())?;
    let mut assigned = vec![vec![]; lanes.len()];
    let mut ids = HashSet::new();
    let names = lanes
        .iter()
        .map(|l| strv(&l["slug"]))
        .collect::<Result<Vec<_>>>()?;
    req(names.iter().collect::<HashSet<_>>().len() == names.len())?;
    for a in list(&x["open_cards"])?
        .iter()
        .chain(list(&x["closed_cards"])?)
    {
        let id = strv(&a["hex6"])?;
        req(ids.insert(id))?;
        let mut choices = vec![];
        for (i, l) in lanes.iter().enumerate() {
            if list(&l["open_card_ids"])?
                .iter()
                .chain(list(&l["closed_card_ids"])?)
                .any(|h| h == id)
            {
                choices.push(i)
            }
        }
        let project = strv(&a["project"])?.split('/').next().unwrap();
        let i = names
            .iter()
            .position(|n| n == &project)
            .filter(|i| choices.is_empty() || choices.contains(i))
            .or_else(|| choices.first().copied())
            .ok_or(err("unbound decision"))?;
        for lane in choices {
            if lane != i {
                assigned[lane].push((stamp(&a["opened"])?.seconds, "card_ref", a));
            }
        }
        assigned[i].push((stamp(&a["opened"])?.seconds, "card", a));
    }
    let mut proofs: BTreeMap<(&str, &str), (OffsetDateTime, &V, usize)> = BTreeMap::new();
    let packets = list(&x["proof_packets"])?;
    for (index, a) in packets.iter().enumerate() {
        req(a["schema"] == "zeo.proof-packet/v1")?;
        let k = (strv(&a["project"])?, strv(&a["task_id"])?);
        let t = stamp(&a["staged_at"])?;
        if let Some((old, old_a, old_index)) = proofs.get(&k) {
            if *old >= t {
                eprintln!("proof superseded: {}", json!({"index":index,"by":old_index,"project":a["project"],"task_id":a["task_id"],"staged_at":a["staged_at"],"origin":origins[index],"replaced_by":origins[*old_index]}));
                continue;
            }
            eprintln!("proof superseded: {}", json!({"index":old_index,"by":index,"project":old_a["project"],"task_id":old_a["task_id"],"staged_at":old_a["staged_at"],"origin":origins[*old_index],"replaced_by":origins[index]}));
        }
        proofs.insert(k, (t, a, index));
    }
    eprintln!("proofs: read {}, published {}, superseded {}", packets.len(), proofs.len(), packets.len() - proofs.len());
    for ((name, _), (t, a, _)) in proofs {
        let i = names
            .iter()
            .position(|s| *s == name.split('/').next().unwrap())
            .ok_or(err("unbound proof"))?;
        assigned[i].push((t.seconds, "proof", a))
    }
    let mut lo = int(&x["now_ts"])?;
    let mut hi = lo;
    let mut counts = BTreeMap::new();
    let mut registry = vec![];
    let mut locs = BTreeMap::<_, Vec<_>>::new();
    type Cells = BTreeMap<usize, BTreeMap<i64, [u64; 4]>>;
    let mut bins = BTreeMap::<String, Cells>::new();
    let papers = x["source_texts"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| json!({"path":k,"body":v}))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for (i, l) in lanes.iter().enumerate() {
        let mut events = std::mem::take(&mut assigned[i]);
        let c = list(&l["commits"])?;
        let s = list(&l["sessions"])?;
        for v in c {
            events.push((int(&v["ts"])?, "commit", v))
        }
        for v in s {
            events.push((int(&v["ended_ts"])?, "session", v))
        }
        events.sort_by_key(|e| std::cmp::Reverse(e.0));
        if i == 0 {
            for v in &papers {
                events.push((0, "paper", v))
            }
        }
        // Serialize once into page groups. Do not clone a full lane of JSON values.
        let mut chunks = Vec::new();
        let mut chunk = vec![b'['];
        let mut chunk_n = 0usize;
        let mut chunk_time = 0i64;
        let source = lines.remove(names[i]);
        let mut repo = repos.remove(names[i]);
        req(source.is_none() || repo.is_none() && c.is_empty())?;
        let streaming = source.is_some() || repo.is_some();
        use io::{BufRead, Read};
        let mut reader = source
            .map(fs::File::open)
            .transpose()?
            .map(io::BufReader::new);
        let mut line = Vec::new();
        let mut normal = events.iter().peekable();
        let mut pending: Option<(i64, V)> = None;
        let mut previous = i64::MAX;
        let mut commits = c.len();
        let mut times = vec![];
        let mut last = 0;
        loop {
            if pending.is_none() {
                if let Some(r) = reader.as_mut() {
                    line.clear();
                    if r.by_ref().take(65537).read_until(b'\n', &mut line)? > 0 {
                        req(line.len() <= 65536)?;
                        let item = parse(&line)?;
                        let ts = int(&item["ts"])?;
                        req(ts <= previous && to_vec(&item)?.len() <= 12900)?;
                        previous = ts;
                        pending = Some((ts, item));
                    }
                } else if let Some(g) = repo.as_mut() {
                    if let Some((ts, loc)) = g.rows.pop() {
                        pending = Some((ts, serde_json::from_slice(&g.data.read(loc)?)?));
                    }
                }
            }
            let owned: V;
            let use_pending = pending.as_ref().is_some_and(|(ts, _)| {
                normal.peek().is_none_or(|(t, k, _)| {
                    ts > t || ts == t && matches!(*k, "session" | "paper" | "commit")
                })
            });
            let (t, k, v) = if use_pending {
                let (ts, item) = pending.take().unwrap();
                owned = item;
                commits += 1;
                (ts, "commit", &owned)
            } else if let Some(&row) = normal.next() {
                row
            } else {
                break;
            };
            *counts.entry(k).or_insert(0u64) += 1;
            let lane = if k == "paper" {
                -1
            } else {
                req((0..99999999999).contains(&t))?;
                lo = lo.min(t);
                hi = hi.max(t);
                let d = gotime::format_rfc3339_utc(OffsetDateTime {
                    seconds: t,
                    nanoseconds: 0,
                })
                .ok_or(err("time"))?;
                let month = d[..4].parse::<i64>().map_err(|_| err("month"))? * 12
                    + d[5..7].parse::<i64>().map_err(|_| err("month"))?
                    - 1;
                for (z, n) in [
                    ("1h", t / 3600),
                    ("6h", t / 21600),
                    ("Day", t / 86400),
                    ("Week", (t + 259200) / 604800),
                    ("Month", month),
                ] {
                    let cell = bins
                        .entry(format!("z{z}/{}", n / 24))
                        .or_default()
                        .entry(i)
                        .or_default()
                        .entry(n % 24)
                        .or_default();
                    cell[match k {
                        "commit" => 0,
                        "session" => 2,
                        _ => 3,
                    }] += 1;
                    if k == "commit" && v["merge"] == true {
                        cell[1] += 1
                    }
                }
                i as i64
            };
            let b = to_vec(v)?;
            if streaming && b.len() > 12900 && chunk_n > 0 && k != "card_ref" {
                chunk.push(b']');
                last = db.push(1, chunk)?;
                times.push(json!([
                    format!("{:011}-{last:010}", 99999999999i64 - chunk_time),
                    last
                ]));
                chunk = vec![b'['];
                chunk_n = 0;
            }
            let item = to_vec(&if k == "card_ref" {
                json!([lane, t, k, v["hex6"]])
            } else if b.len() > 12900 {
                json!([lane, t, k, null, db.blob(&b)?])
            } else {
                json!([lane, t, k, v])
            })?;
            req(item.len() + 3 <= 16330)?;
            if chunk.len() + item.len() + 3 > 16330 {
                chunk.push(b']');
                if streaming {
                    chunk.shrink_to_fit();
                    last = db.push(1, chunk)?;
                    times.push(json!([
                        format!("{:011}-{last:010}", 99999999999i64 - chunk_time),
                        last
                    ]));
                } else {
                    chunks.push((chunk, chunk_n, chunk_time));
                }
                chunk = vec![b'['];
                chunk_n = 0;
            }
            if chunk_n > 0 {
                chunk.push(b',')
            }
            if streaming && k != "card_ref" {
                let page = db.count as u32;
                let j = chunk_n;
                if k == "card" {
                    db.index
                        .insert(format!("r{}", strv(&v["hex6"])?), json!([page, j]));
                }
                match k {
                    "card" | "proof" => locs
                        .entry(if k == "card" { "c" } else { "f" })
                        .or_default()
                        .push((-t, page, j)),
                    "paper" => {
                        db.index
                            .insert(format!("p{}", strv(&v["path"])?), json!([page, j]));
                    }
                    _ => (),
                }
                db.text(
                    page,
                    j as u32,
                    v,
                    k,
                    if k == "paper" { "" } else { names[i] },
                )?;
            }
            chunk.extend(item);
            chunk_n += 1;
            chunk_time = t;
        }
        if chunk_n > 0 {
            chunk.push(b']');
            if streaming {
                chunk.shrink_to_fit();
                last = db.push(1, chunk)?;
                times.push(json!([
                    format!("{:011}-{last:010}", 99999999999i64 - chunk_time),
                    last
                ]));
            } else {
                chunks.push((chunk, chunk_n, chunk_time));
            }
        }
        let mut pos = 0;

        for (bytes, count, t) in chunks {
            let page = db.push(1, bytes)?;
            last = page;
            times.push(json!([
                format!("{:011}-{page:010}", 99999999999i64 - t),
                page
            ]));
            for j in 0..count {
                let (t, k, v) = events[pos];
                pos += 1;
                if k == "card_ref" {
                    continue;
                }
                if k == "card" {
                    db.index
                        .insert(format!("r{}", strv(&v["hex6"])?), json!([page, j]));
                }
                match k {
                    "card" | "proof" => locs
                        .entry(if k == "card" { "c" } else { "f" })
                        .or_default()
                        .push((-t, page, j)),
                    "paper" => {
                        db.index
                            .insert(format!("p{}", strv(&v["path"])?), json!([page, j]));
                    }
                    _ => (),
                }
                db.text(
                    page,
                    j as u32,
                    v,
                    k,
                    if k == "paper" { "" } else { names[i] },
                )?
            }
        }
        let mut reg = vec![
            json!(names[i]),
            l["group"].clone(),
            json!(commits),
            json!(s.len()),
        ];
        if last > 0 {
            reg.extend([json!(db.tree(times)?), json!(last)])
        }
        registry.push(reg)
    }
    for (prefix, mut a) in locs {
        a.sort_unstable();
        for (j, (_, p, slot)) in a.into_iter().enumerate() {
            db.index
                .insert(format!("{prefix}{j:010}"), json!([p, slot]));
        }
    }
    for (k, v) in bins {
        let start = db.count;
        for g in groups(v.into_iter().map(|(i, c)| json!([i, c])).collect())? {
            db.push(3, to_vec(&g)?)?;
        }
        db.index.insert(k, json!([start, db.count]));
    }
    req(lines.is_empty() && repos.is_empty())?;
    drop(assigned);
    drop(names);
    drop(x);
    let tree = db.finish()?;
    let mut ctx = random::<32>()?;
    ctx[16..24].copy_from_slice(&1u64.to_le_bytes());
    ctx[24..].copy_from_slice(&db.n.to_le_bytes());
    let root = json!({"schema":"zeo.timeline/v9","context":hex(&ctx),"pages":db.count,"lanes":registry,"counts":counts,"lo":lo,"hi":hi,"n":db.n,"avg":db.dl as f64/db.n.max(1) as f64,"tree":tree});
    let root_bytes = to_vec(&root)?;
    req(root_bytes.len() <= 16364)?;
    let mut data = Vec::new();
    data.extend(master);
    data.extend(b"DOSTENC1");
    data.extend(1u32.to_le_bytes());
    data.extend(random::<16>()?);
    data.extend(ctx);
    data.extend((db.count as u32).to_le_bytes());
    let mut spool = db.spill.ok_or(err("no pages"))?;
    spool.rewind()?;
    data.extend(0u32.to_le_bytes());
    data.extend((root_bytes.len() as u32).to_le_bytes());
    data.extend(root_bytes);
    data.resize(96 + 16372, 0);
    let mut frames =
        (0..db.count - 1).map(|i| spool.read((i as u64 * 16388, 16388)).map(io::Cursor::new));
    let tmp = out.with_extension(format!("{}.partial", hex(&random::<16>()?)));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let mut cur = io::Cursor::new(data);
    struct Feed<F>(F);
    impl<F: FnMut(&mut [u8]) -> io::Result<usize>> io::Read for Feed<F> {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            (self.0)(b)
        }
    }
    let stream = Feed(|b: &mut [u8]| {
        use io::Read;
        if b.is_empty() {
            return Ok(0);
        }
        loop {
            let n = cur.read(b)?;
            if n > 0 {
                return Ok(n);
            }
            match frames.next() {
                Some(next) => cur = next?,
                None => return Ok(0),
            }
        }
    });
    let written = super::seal(stream, &mut f)
        .and_then(|_| f.sync_all())
        .and_then(|_| fs::hard_link(&tmp, out));
    fs::remove_file(tmp)?;
    written?;
    println!("{}", root["counts"]);
    Ok(())
}
fn read_asset(base: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let p = base.join(name);
    if !p.try_exists()? {
        return Ok(None);
    }
    let file = p.canonicalize()?;
    req(file.starts_with(base) && !Path::new(name).is_absolute() && file.is_file())?;
    Ok(Some(fs::read(file)?))
}
pub fn run() -> Result<()> {
    let mut a = std::env::args().skip(1);
    let usage =
        "pack INPUT OUTPUT --new-key PATH | --key-file PATH [--proof JSON] [--asset-dir DIR]";
    req(a.next().as_deref() == Some("pack"))?;
    let input = a.next().ok_or(err(usage))?;
    let src = fs::read_to_string(&input)?;
    let output = PathBuf::from(a.next().ok_or(err(usage))?);
    req(!output.try_exists()?)?;
    let text = if src.trim_start().starts_with('{') {
        &src
    } else {
        src.split_once("const DATA = ")
            .ok_or(err("missing DATA"))?
            .1
    };
    let mut stream = serde_json::Deserializer::from_str(text).into_iter::<V>();
    let mut x = stream.next().ok_or(err("missing data"))??;
    exact_numbers(&text.as_bytes()[..stream.byte_offset()])?;
    unique_keys(&text.as_bytes()[..stream.byte_offset()]).map_err(|_| {
        let kind = if src.trim_start().starts_with('{') { "raw" } else { "embedded" };
        err(&format!("input.duplicate-key {}", json!({"kind":kind,"path":input})))
    })?;
    req(x.is_object())?;
    if x.get("proof_packets").is_none() {
        x["proof_packets"] = json!([])
    }
    if x["source_texts"].is_null() {
        x["source_texts"] = json!({})
    }
    req(x["source_texts"].is_object() && x["proof_packets"].is_array())?;
    let kind = if src.trim_start().starts_with('{') { "raw" } else { "embedded" };
    let mut origins: Vec<V> = (0..list(&x["proof_packets"])?.len()).map(|i| json!({"kind":kind,"path":input,"index":i})).collect();
    // Only legacy HTML DATA can omit schema. Standalone packets stay strict.
    if !src.trim_start().starts_with('{') {
        for (index, packet) in x["proof_packets"].as_array_mut().unwrap().iter_mut().enumerate() {
            if !packet.is_object() {
                return Err(proof_error("proof.schema", "schema", &origins[index]));
            }
            if packet.get("schema").is_none() {
                if packet.get("schema_inferred").is_some() {
                    return Err(proof_error("proof.provenance", "schema_inferred", &origins[index]));
                }
                for field in ["project", "task_id", "status"] {
                    if !packet[field].as_str().is_some_and(|s| !s.trim().is_empty()) {
                        return Err(proof_error("proof.field", field, &origins[index]));
                    }
                }
                packet["schema"] = json!("zeo.proof-packet/v1");
                packet["schema_inferred"] = json!(true);
            }
        }
    }
    let mut repos = BTreeMap::new();
    let mut lines = BTreeMap::new();
    let mut base = None;
    let mut master = None;
    while let Some(flag) = a.next() {
        let path = PathBuf::from(a.next().ok_or(err(usage))?);
        match flag.as_str() {
            "--commit-lines" => {
                let (slug, file) = path
                    .to_str()
                    .and_then(|p| p.split_once('='))
                    .ok_or(err("lane=path"))?;
                req(lines.insert(slug.to_owned(), PathBuf::from(file)).is_none())?;
            }
            "--new-key" if master.is_none() => {
                let k = random::<32>()?;
                let mut f = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)?;
                writeln!(f, "{}", hex(&k))?;
                f.sync_all()?;
                master = Some(k)
            }
            "--key-file" if master.is_none() => {
                let s = fs::read_to_string(path)?;
                let s = s.trim();
                req(s.len() == 64 && s.is_ascii())?;
                let mut k = [0; 32];
                for (i, b) in k.iter_mut().enumerate() {
                    *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
                        .map_err(|_| err("hex key required"))?
                }
                master = Some(k)
            }
            "--proof" => {
                let origin = json!({"kind":"proof","path":path.to_str().ok_or(err("proof path"))?});
                let bytes = fs::read(&path)?;
                let packet: V = serde_json::from_slice(&bytes).map_err(|e| {
                    if e.to_string().starts_with("number out of range") {
                        proof_error("proof.number", "number", &origin)
                    } else {
                        io::Error::from(e)
                    }
                })?;
                exact_numbers(&bytes).map_err(|_| proof_error("proof.number", "number", &origin))?;
                unique_keys(&bytes).map_err(|_| err(&format!("input.duplicate-key {origin}")))?;
                x["proof_packets"].as_array_mut().unwrap().push(packet);
                origins.push(origin);
            }
            "--repo" => {
                let (slug, lane) = import_repo(&mut x, path.to_str().ok_or(err("repo path"))?)?;
                req(repos.insert(slug, lane).is_none())?;
            }
            "--asset-dir" => base = Some(path.canonicalize()?),
            _ => return Err(err(usage)),
        }
    }
    let k = master.ok_or(err(usage))?;
    req(k != [0; 32])?;
    let mut extra = std::collections::BTreeSet::new();
    for (index, packet) in list(&x["proof_packets"])?.iter().enumerate() {
        if packet["schema"] != "zeo.proof-packet/v1" {
            return Err(proof_error("proof.schema", "schema", &origins[index]));
        }
        for field in ["project", "task_id"] {
            if !packet[field].as_str().is_some_and(|s| !s.trim().is_empty()) {
                return Err(proof_error("proof.field", field, &origins[index]));
            }
        }
        let name = strv(&packet["project"])?.split('/').next().unwrap();
        if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
            return Err(proof_error("proof.project", "project", &origins[index]));
        }
        if !list(&x["lanes"])?.iter().any(|l| l["slug"] == name) {
            extra.insert(name.to_owned());
        }
    }
    for name in extra {
        eprintln!("Added evidence lane for unbound proof");
        x["lanes"]
            .as_array_mut()
            .ok_or(err("lanes"))?
            .push(json!({"slug":name,"group":"Evidence","commits":[],"sessions":[]}));
    }
    let mut images = BTreeMap::new();
    for (index, packet) in x["proof_packets"].as_array_mut().unwrap().iter_mut().enumerate() {
        if (packet.get("staged_at").is_none() || packet["staged_at"].as_str() == Some(""))
            && packet.get("staged_at_source").is_some() {
            return Err(proof_error("proof.provenance", "staged_at_source", &origins[index]));
        }
        let mut validate = || -> Result<()> {
            if packet.get("staged_at").is_none() || packet["staged_at"].as_str() == Some("") {
                let f = list(&packet["artifacts"])?
                    .iter()
                    .filter_map(|a| {
                        Path::new(a["file"].as_str()?)
                            .file_name()?
                            .to_str()?
                            .get(..13)
                    })
                    .filter(|s| {
                        s.bytes()
                            .enumerate()
                            .all(|(i, b)| if i == 8 { b == 45 } else { b.is_ascii_digit() })
                    })
                    .max()
                    .ok_or(err("artifact time"))?;
                packet["staged_at"] = json!(format!(
                    "{}-{}-{}T{}:{}:00Z",
                    &f[..4],
                    &f[4..6],
                    &f[6..8],
                    &f[9..11],
                    &f[11..13]
                ));
                packet["staged_at_source"] = json!("artifact_filename");
            }
            proof_stamp(&packet["staged_at"])?;
            Ok(())
        };
        validate().map_err(|_| proof_error("proof.time", "staged_at", &origins[index]))?;
    }
    if let Some(base) = base {
        let mut docs = BTreeMap::new();
        for packet in list(&x["proof_packets"])? {
            for a in list(&packet["artifacts"])? {
                let name = strv(&a["file"])?;
                if name.ends_with(".md") || name.ends_with(".txt") {
                    if let Some(b) = read_asset(&base, name)? {
                        use sha2::Digest;
                        req(hex(&sha2::Sha256::digest(&b)) == strv(&a["sha256"])?)?;
                        docs.insert(
                            name.to_owned(),
                            String::from_utf8(b).map_err(|_| err("utf8"))?,
                        );
                    }
                }
            }
        }
        for (name, s) in docs {
            x["source_texts"][name] = json!(s)
        }
        for card in list(&x["open_cards"])?
            .iter()
            .chain(list(&x["closed_cards"])?)
        {
            for a in list(&card["sources"])? {
                if a["kind"] == "image" {
                    let name = strv(&a["href"])?;
                    if let Some(b) = read_asset(&base, name)? {
                        if let Some(d) = a["sha256"].as_str() {
                            use sha2::Digest;
                            req(hex(&sha2::Sha256::digest(&b)) == d)?
                        }
                        req(b.len() <= 8388608
                            && (b.starts_with(b"\x89PNG\r\n\x1a\n")
                                || b.starts_with(&[255, 216, 255])
                                || b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP")))?;
                        images.insert(name.to_owned(), b);
                    }
                }
            }
        }
    }
    drop(src);
    export(x, &output, k, images, lines, repos, origins)
}
struct GitLane {
    data: Spill,
    rows: Vec<(i64, (u64, u32))>,
}
fn import_repo(x: &mut V, spec: &str) -> Result<(String, GitLane)> {
    let (slug, path) = spec.split_once('=').ok_or(err("expected lane=repo"))?;
    req(!slug.is_empty())?;
    let git = |args: &[&str]| -> Result<String> {
        let result = std::process::Command::new("git")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .arg("-C")
            .arg(path)
            .args(args)
            .output()?;
        req(result.status.success())?;
        String::from_utf8(result.stdout).map_err(|_| err("git UTF-8"))
    };
    if git(&["rev-parse", "--is-shallow-repository"])?.trim() != "false" {
        return Err(err(&format!(
            "shallow repository for {slug}. Fetch complete history before export"
        )));
    }
    let refs = git(&["show-ref", "--head"])?;
    let lanes = x["lanes"].as_array_mut().ok_or(err("lanes"))?;
    if !lanes.iter().any(|l| l["slug"] == slug) {
        lanes.push(json!({"slug":slug,"group":"Git","commits":[],"sessions":[]}));
    }
    let l = lanes.iter_mut().find(|l| l["slug"] == slug).unwrap();
    let mut matches = HashMap::new();
    let mut lengths = BTreeMap::new();
    for item in list(&l["commits"])? {
        let h = strv(&item["sha"])?;
        req(!h.is_empty() && h.is_ascii() && h.len() <= 64)?;
        matches.insert(h.to_owned(), 0usize);
        lengths.insert(h.len(), ());
    }
    let mut data = Spill::new(&std::env::temp_dir())?;
    let mut rows = Vec::new();
    use std::io::{BufRead, Read};
    use std::process::{Command, Stdio};
    let mut child = Command::new("git")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .arg("-C")
        .arg(path)
        .args([
            "log",
            "--all",
            "--no-show-signature",
            "--format=%H%x00%ct%x00%an%x00%P%x00%s",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let read = (|| -> Result<()> {
        let mut output = io::BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            if output.by_ref().take(16777217).read_line(&mut line)? == 0 {
                break;
            }
            req(line.len() <= 16777216)?;
            let z = line
                .trim_end_matches(['\n', '\r'])
                .splitn(5, '\0')
                .collect::<Vec<_>>();
            req(z.len() == 5 && z[0].is_ascii())?;
            for &n in lengths.keys() {
                if n <= z[0].len() {
                    if let Some(k) = matches.get_mut(&z[0][..n]) {
                        *k += 1;
                        req(*k <= 1)?;
                    }
                }
            }
            let ts = z[1].parse::<i64>().map_err(|_| err("commit time"))?;
            let value = json!({"sha":z[0],"ts":ts,"author":z[2],"merge":z[3].split_whitespace().count()>1,"subject":z[4]});
            rows.push((ts, data.append(to_vec(&value)?)?));
        }
        Ok(())
    })();
    if read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    req(status.success() && refs == git(&["show-ref", "--head"])? && !rows.is_empty())?;
    l["commits"]
        .as_array_mut()
        .unwrap()
        .retain(|r| matches[r["sha"].as_str().unwrap()] == 0);
    data.rewind()?;
    rows.sort_unstable_by_key(|(t, (pos, _))| (*t, std::cmp::Reverse(*pos)));
    Ok((slug.to_owned(), GitLane { data, rows }))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn minutes_and_fractional_offsets() {
        assert_eq!(
            stamp(&json!("2026-12-29T00:41Z")).unwrap(),
            stamp(&json!("2026-12-29T01:41:00+01:00")).unwrap()
        );
        assert!(
            stamp(&json!("2026-12-29T00:41:00.000000001Z")).unwrap()
                > stamp(&json!("2026-12-29T00:41Z")).unwrap()
        )
    }
    #[test]
    fn too_big() {
        assert!(Pages::default().push(0, vec![0; 16365]).is_err());
        assert!(groups(vec![json!("x".repeat(16400))]).is_err());
    }
    #[test]
    fn tree_fanout() {
        let mut p = Pages::default();
        let node = p
            .tree(
                (0..6000)
                    .map(|i| json!([format!("c{i:010}"), [100, i]]))
                    .collect(),
            )
            .unwrap();
        assert!(node > 1);
    }
}
