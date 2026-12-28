//! Reference path for freshness. Verify the complete issuing prefix at the target cut.
use super::*;

#[derive(Debug, PartialEq, Eq)]
pub enum LineageMatch {
    ExactSnapshotPin,
    VerifiedPrefix,
}
#[derive(Debug, PartialEq, Eq)]
pub enum FreshnessState {
    Current,
    ConflictedTie,
    Superseded,
    SupersededIntoTie,
    RetractedEmpty,
    DisplacedByState(String),
}
#[derive(Debug)]
pub struct Winner {
    pub offset: u64,
    pub hash: String,
    /// Mutable targets have no inventory pin. Never mint a snapshot URI for them.
    pub uri: Option<String>,
}
#[derive(Debug)]
pub struct UriInspection {
    pub lineage: LineageMatch,
    pub checked_cut: String,
    pub key: String,
    pub offset: u64,
    pub order: u64,
    pub high_water: u64,
    pub body: Vec<u8>,
    pub state: FreshnessState,
    /// Cross-key routing hint, separate from same-key winners. Indexed reads only.
    pub owner_uri: Option<String>,
    pub winners: Vec<Winner>,
}

impl Mounted {
    /// Both snapshots must be opened with independently trusted inventory pins.
    pub fn inspect_uri(&self, origin: &Mounted, uri: &str) -> Result<UriInspection> {
        require(self.a.id == origin.a.id)?;
        inspect(origin, uri, &self.a.head, Some(&self.a.root), |i| {
            self.a.input(&journal::log(i))
        })
    }
}
impl LiveStore {
    /// The application supplies the writer's store namespace. Verify the committed
    /// journal including the active tail, irrespective of projection flush state.
    pub fn inspect_uri(&self, store: &str, origin: &Mounted, uri: &str) -> Result<UriInspection> {
        require(store == origin.a.id)?;
        inspect(origin, uri, &self.writer.cut_for_bundle()?, None, |i| {
            file(&self.dir.join(&journal::log(i)[8..])).map(Input::Native)
        })
    }
}
fn inspect(
    origin: &Mounted,
    uri: &str,
    head: &Snapshot,
    pin: Option<&str>,
    open: impl Fn(u64) -> Result<Input>,
) -> Result<UriInspection> {
    let a = &origin.a;
    require(a.head.count <= head.count)?;
    let body = origin.deref_uri(uri)?;
    let offset = uri
        .split_once('#')
        .and_then(|(s, _)| s.rsplit_once('/'))
        .and_then(|(_, v)| v.parse::<u64>().ok())
        .ok_or_else(bad)?;
    let mut producer = String::new();
    journal::read_matching(a, offset, |p| {
        producer = p.to_owned();
        true
    })?;
    let (_, key, _, order) = producer_parts(&producer).ok_or_else(bad)?;
    let state_key = extract_meta(&body).state_key;
    let mut displaced = false;
    let mut high = 0;
    let mut winners = BTreeMap::new();
    let mut owners = BTreeMap::<String, u64>::new();
    let mut prefix = Snapshot::default();
    let checked = journal::replay(65536, open, head.count, |i, k, id, value| {
        if i < a.head.count {
            prefix.apply(i, k, id, value);
        }
        if i == offset {
            require(id == producer && stored_content(value).ok_or_else(bad)?.1 == body)?;
        }
        let meta = extract_meta(stored_content(value).ok_or_else(bad)?.1);
        if let Some(t) = meta.supersedes_offset.filter(|&t| t < i) {
            if winners.remove(&t).is_some() {
                displaced = false;
            }
        }
        if let Some(s) = &meta.state_key {
            if let Some(t) = owners.remove(s) {
                if winners.remove(&t).is_some() {
                    displaced = winners.is_empty() && t == offset && k != key;
                }
            }
        }
        if k == key {
            let (_, _, hash, n) = producer_parts(id).ok_or_else(bad)?;
            if n > high {
                high = n;
                displaced = false;
                winners.clear();
                owners.clear();
            }
            if n == high {
                if let Some(s) = meta.state_key {
                    owners.insert(s, i);
                }
                displaced = false;
                winners.insert(
                    i,
                    Winner {
                        offset: i,
                        hash: hash.to_owned(),
                        uri: pin.map(|p| format!("dost://{}@{p}/{i}#{hash}", a.id)),
                    },
                );
            }
        }
        Ok(())
    })?;
    require(checked.token() == head.token())?;
    if prefix.token() != a.head.token() {
        return Err(invalid("divergent journal prefix"));
    }
    let state = match (winners.contains_key(&offset), winners.len()) {
        (true, 1) => FreshnessState::Current,
        (true, _) => FreshnessState::ConflictedTie,
        (false, 0) if displaced => FreshnessState::DisplacedByState(state_key.ok_or_else(bad)?),
        (false, 0) => FreshnessState::RetractedEmpty,
        (false, 1) => FreshnessState::Superseded,
        _ => FreshnessState::SupersededIntoTie,
    };
    Ok(UriInspection {
        lineage: if pin == Some(a.root.as_str()) {
            LineageMatch::ExactSnapshotPin
        } else {
            LineageMatch::VerifiedPrefix
        },
        checked_cut: head.token(),
        key: key.to_owned(),
        offset,
        order,
        high_water: high,
        body,
        state,
        owner_uri: None,
        winners: winners.into_values().collect(),
    })
}

#[test]
fn prefix_fork_and_displacement() -> Result<()> {
    let dir = crate::index::tests::temp_store_dir("prefix-fork");
    let mut w = LiveStore::open(&dir.join("one"))?;
    let mut fork = LiveStore::open(&dir.join("two"))?;
    let body = b"---\nstate_key: calendar\n---\nfriday";
    for (writer, other) in [(&mut w, &b"alpha"[..]), (&mut fork, &b"bravo"[..])] {
        writer.put_auto("unrelated", other, None, "doc")?;
        writer.put_auto("delivery", body, Some(3), "doc")?;
    }
    let path = dir.join("a.dost");
    let pin = w.export(&path, "team", 1)?;
    let a = SnapshotFile::open_readonly(&path, Some(&pin))?.mount()?;
    let uri = a.uri(&a.live(&["friday"], 1)?.results[0]);
    assert_eq!(a.inspect_uri(&a, &uri)?.lineage, LineageMatch::ExactSnapshotPin);
    assert!(fork.inspect_uri("team", &a, &uri).is_err());
    assert!(w.inspect_uri("foreign", &a, &uri).is_err());
    w.put_auto("other", b"---\nstate_key: calendar\n---\ntransfer", None, "doc")?;
    let status = FreshnessState::DisplacedByState("calendar".into());
    assert_eq!(w.inspect_uri("team", &a, &uri)?.state, status);
    let second = dir.join("b.dost");
    let pin = w.export(&second, "team", 2)?;
    let b = SnapshotFile::open_readonly(&second, Some(&pin))?.mount()?;
    assert_eq!(b.inspect_uri(&a, &uri)?.state, status);
    drop((w, fork));
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}
