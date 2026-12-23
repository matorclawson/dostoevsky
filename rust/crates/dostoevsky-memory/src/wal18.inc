use std::collections::VecDeque;
const W: usize = 32;
const PAGE: u64 = 4096;
const BASE: u64 = 2 * PAGE;
const HEADER: usize = 48;
/// The bytes at the start of each checkpoint page that no slot covers. A compartment keeps its immutable file
/// header in the first page's.
const HEAD: u64 = 64;
const SLOT: u64 = PAGE - HEAD;
const MAX: usize = 300000;
#[derive(Clone, Debug, PartialEq, Eq)]
struct Receipt {
    scope: u64,
    id: u64,
    seq: u64,
    digest: Key,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    seq: u64,
    end: u64,
    head: Key,
    recent: VecDeque<Receipt>,
    suffix: [u8; 40],
}
impl State {
    fn empty() -> Self {
        Self {
            seq: 0,
            end: BASE,
            head: [0; 32],
            suffix: [0; 40],
            recent: VecDeque::new(),
        }
    }
    fn decide(&self, scope: u64, id: u64, body: &[u8]) -> R<Option<u64>> {
        let epoch = id >> 32;
        let current = self.seq / W as u64;
        if epoch > current {
            return Err(bad());
        }
        if epoch < current.saturating_sub(1) {
            return Err(io::Error::other("expired issue epoch"));
        }
        if let Some(r) = self.recent.iter().find(|r| r.id == id && r.scope == scope) {
            if hash(body) != r.digest {
                return Err(bad());
            }
            return Ok(Some(r.seq));
        }
        if epoch != current {
            return Err(bad());
        }
        Ok(None)
    }
    #[allow(clippy::manual_is_multiple_of)] // carried v42.28 code, kept as delivered
    fn accept(&mut self, r: Receipt, bytes: usize, head: Key) {
        if r.seq % W as u64 == 0 {
            self.recent.retain(|a| a.id >> 32 == r.id >> 32);
        }
        self.seq = r.seq;
        self.end += bytes as u64;
        self.head = head;
        self.recent.push_back(r);
    }
}
fn checkpoint(f: &File, k: &Key, s: &State) -> R<()> {
    stage_checkpoint(f,k,s)?;
    f.sync_data()
}
fn stage_checkpoint(f: &File, k: &Key, s: &State) -> R<()> {
    let slot = (s.seq / W as u64) % 2;
    let salt = random::<16>()?;
    let mut b = s.seq.to_be_bytes().to_vec();
    b.extend(s.end.to_be_bytes());
    b.extend(s.head);
    for r in &s.recent {
        b.extend(r.scope.to_be_bytes());
        b.extend(r.id.to_be_bytes());
        b.extend(r.digest);
    }
    b.resize(SLOT as usize - 32, 0);
    b[2048..2088].copy_from_slice(&s.suffix);
    let enc = seal(&cipher(k, &salt, b"r423.slot")?, 0, &slot.to_be_bytes(), b)?;
    f.write_all_at(&[&salt[..], &enc].concat(), slot * PAGE + HEAD)
}
fn slot(f: &File, k: &Key, n: u64) -> R<State> {
    slot_at(f, k, n, HEAD)
}
/// `skip` is `HEAD`, or zero for a WAL written before the file header, whose slots filled their pages.
#[allow(clippy::manual_is_multiple_of)] // carried v42.28 code, kept as delivered
fn slot_at(f: &File, k: &Key, n: u64, skip: u64) -> R<State> {
    let b = read(f, n * PAGE + skip, (PAGE - skip) as usize)?;
    let p = open(
        &cipher(k, &b[..16].try_into().unwrap(), b"r423.slot")?,
        0,
        &n.to_be_bytes(),
        b[16..].to_vec(),
    )?;
    let mut s = State {
        seq: u(&p),
        end: u(&p[8..]),
        head: p[16..48].try_into().unwrap(),
        suffix: p[2048..2088].try_into().unwrap(),
        recent: VecDeque::new(),
    };
    if s.seq % W as u64 != 0 || (s.seq / W as u64) % 2 != n || s.end < BASE {
        return Err(bad());
    }
    if s.seq > 0 {
        for (i, r) in p[48..48 + 48 * W].chunks_exact(48).enumerate() {
            let id = u(&r[8..]);
            let seq = s.seq - W as u64 + 1 + i as u64;
            if id >> 32 != (seq - 1) / W as u64 {
                return Err(bad());
            }
            s.recent.push_back(Receipt {
                scope: u(r),
                id,
                seq,
                digest: r[16..].try_into().unwrap(),
            });
        }
    }
    Ok(s)
}
fn initialize(f: &File, k: &Key) -> R<State> {
    if f.metadata()?.len() != 0 {
        return Err(bad());
    }
    f.set_len(BASE)?;
    let s = State::empty();
    checkpoint(f, k, &s)?;
    Ok(s)
}
#[cfg(test)]
fn frame(k: &Key, s: &State, scope: u64, id: u64, body: &[u8]) -> R<Vec<u8>> {
    frame_mode(false, k, s, scope, id, body)
}
fn frame_mode(plain_mode: bool, k: &Key, s: &State, scope: u64, id: u64, body: &[u8]) -> R<Vec<u8>> {
    if body.is_empty() || body.len() > MAX || s.decide(scope, id, body)?.is_some() {
        return Err(bad());
    }
    let salt = random::<16>()?;
    let mut b = scope.to_be_bytes().to_vec();
    b.extend(id.to_be_bytes());
    b.extend(body);
    let seq = s.seq.checked_add(1).ok_or_else(bad)?;
    b.extend(b"COMMIT42");
    b.extend(seq.to_be_bytes());
    b.extend(hash(body));
    let a = [s.head.as_slice(), &seq.to_be_bytes()].concat();
    let ctx = cipher(k, &salt, b"r423.wal")?;
    let header = seal(
        &ctx,
        0,
        &a,
        [&seq.to_be_bytes()[..], &(b.len() as u64 + 16).to_be_bytes()].concat(),
    )?;
    let payload = if plain_mode {
        let tag = seal(&ctx, 2, &[header.as_slice(), &b].concat(), vec![])?;
        b.extend(tag);
        b
    } else {
        seal(&ctx, 1, &header, b)?
    };
    Ok([&salt[..], &header, &payload].concat())
}
fn append(f: &File, k: &Key, s: &mut State, scope: u64, id: u64, body: &[u8]) -> R<u64> {
    append_mode(false, f, k, s, scope, id, body)
}
#[allow(clippy::manual_is_multiple_of)] // carried v42.28 code, kept as delivered
fn append_mode(plain_mode: bool, f: &File, k: &Key, s: &mut State, scope: u64, id: u64, body: &[u8]) -> R<u64> {
    if let Some(seq) = s.decide(scope, id, body)? {
        return Ok(seq);
    }
    let b = frame_mode(plain_mode, k, s, scope, id, body)?;
    f.write_all_at(&b, s.end)?;
    f.sync_data()?;
    s.suffix = suffix(body);
    s.accept(
        Receipt {
            scope,
            id,
            seq: s.seq + 1,
            digest: hash(body),
        },
        b.len(),
        hash(&b),
    );
    if s.seq % W as u64 == 0 {
        checkpoint(f, k, s)?
    }
    Ok(s.seq)
}
struct Recovery {
    state: State,
    replayed: u64,
    incomplete: u64,
}
fn recover(f: &File, k: &Key) -> R<Recovery> {
    recover_mode(false, |_, _| Ok(()), f, k)
}
fn recover_mode(plain_mode: bool, visit: impl FnMut(u64, &[u8]) -> R<()>, f: &File, k: &Key) -> R<Recovery> {
    let s = match (slot(f, k, 0), slot(f, k, 1)) {
        (Ok(a), Ok(b)) => {
            if a.seq > b.seq {
                a
            } else {
                b
            }
        }
        (Ok(a), Err(_)) | (Err(_), Ok(a)) => a,
        _ => return Err(bad()),
    };
    replay_from(plain_mode, visit, f, k, s)
}
fn replay_from(
    plain_mode: bool,
    visit: impl FnMut(u64, &[u8]) -> R<()>,
    f: &File,
    k: &Key,
    s: State,
) -> R<Recovery> {
    replay_scan(plain_mode,visit,f,k,s,true)
}
fn replay_scan(plain_mode:bool,visit:impl FnMut(u64,&[u8])->R<()>,f:&File,k:&Key,s:State,bounded:bool)->R<Recovery>{
    let size = f.metadata()?.len();
    scan_to(plain_mode,visit,f,k,s,bounded,size)
}
fn scan_to(plain_mode:bool,mut visit:impl FnMut(u64,&[u8])->R<()>,f:&File,k:&Key,mut s:State,bounded:bool,size:u64)->R<Recovery>{
    let start=s.seq;
    if s.end > size {
        return Err(bad());
    }
    while s.end < size {
        if bounded && s.seq - start >= 2 * W as u64 {
            return Err(bad());
        }
        if size - s.end < HEADER as u64 {
            break;
        }
        let h = read(f, s.end, HEADER)?;
        let ctx = cipher(k, &h[..16].try_into().unwrap(), b"r423.wal")?;
        let id = s.seq.checked_add(1).ok_or_else(bad)?;
        let a = [s.head.as_slice(), &id.to_be_bytes()].concat();
        let desc = open(&ctx, 0, &a, h[16..].to_vec())?;
        let len = u(&desc[8..]);
        if u(&desc) != id || !(81..=MAX as u64 + 80).contains(&len) {
            return Err(bad());
        }
        if size - s.end < HEADER as u64 + len {
            break;
        }
        let sealed = read(f, s.end + HEADER as u64, len as usize)?;
        let head = hash(&[&h[..], &sealed].concat());
        let plain = if plain_mode {
            let (data, tag) = sealed.split_at(sealed.len() - 16);
            open(&ctx, 2, &[&h[16..], data].concat(), tag.to_vec())?;
            data.to_vec()
        } else {
            open(&ctx, 1, &h[16..], sealed)?
        };
        let scope = u(&plain);
        let (data, end) = plain.split_at(plain.len() - 48);
        let digest = hash(&data[16..]);
        let gid = u(&data[8..]);
        if s.decide(scope, gid, &data[16..])?.is_some()
            || &end[..8] != b"COMMIT42"
            || u(&end[8..]) != id
            || end[16..] != digest
        {
            return Err(bad());
        }
        visit(scope, &data[16..])?;
        s.suffix = suffix(&data[16..]);
        s.accept(
            Receipt {
                scope,
                id: gid,
                seq: id,
                digest,
            },
            HEADER + len as usize,
            head,
        );
    }
    let incomplete = size - s.end;
    Ok(Recovery {
        replayed: s.seq - start,
        state: s,
        incomplete,
    })
}
#[allow(clippy::manual_is_multiple_of)] // carried v42.28 code, kept as delivered
fn resume(f: &File, k: &Key, r: Recovery) -> R<State> {
    if r.incomplete > 0 {
        return Err(io::Error::other("partial tail needs explicit reconciliation"));
    }
    // Refresh a missing or interrupted checkpoint before crossing the next boundary.
    if r.state.seq % W as u64 == 0 {
        checkpoint(f, k, &r.state)?
    } else if r.replayed >= W as u64 {
        return Err(io::Error::other("repair degraded checkpoint first"));
    }
    f.sync_data()?;
    Ok(r.state)
}
fn suffix(bytes: &[u8]) -> [u8; 40] {
    if bytes.len() < 40 {
        return [0; 40];
    }
    bytes[bytes.len() - 40..].try_into().unwrap()
}
