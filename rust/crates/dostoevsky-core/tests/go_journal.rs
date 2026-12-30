//! A journal written by the Go engine opens in this one: every retained record, the group's position and the retry
//! identity of a message read as the Go engine wrote them. `rust/testdata/go_journal_vectors.go` wrote the two files.

use dostoevsky_core::entry::Config;
use dostoevsky_core::node::{Context, Message, Node, Partition};
use dostoevsky_format::gobind::Slice;

const JOURNAL: &[u8] = include_bytes!("../../../testdata/go-journal.v1");
const WANT: &str = include_str!("../../../testdata/go-journal-go.txt");

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The position and the records at offsets `5..35`, written as the Go program wrote them.
fn dump(n: &Node, ctx: &Context, p: &Partition) -> String {
    let position = n.position(ctx, p, "g").unwrap();
    let state = position.state.unwrap_or_default();
    let mut out = format!("pos {} {}\n", position.next, hex(&state));
    for offset in 5..35 {
        let r = n.read(ctx, p, offset, false).unwrap();
        out.push_str(&format!(
            "rec {} {} {} {} {}\n",
            r.offset,
            r.time.seconds * 1_000_000_000 + i64::from(r.time.nanoseconds),
            hex(r.key.as_bytes()),
            hex(r.id.as_bytes()),
            hex(r.value.get().unwrap_or_default()),
        ));
    }
    out
}

fn message(i: usize) -> Message {
    Message {
        key: format!("k<&>é{}", i % 3),
        id: format!("id-{i}"),
        value: Some(format!("{}{i}", "v".repeat(i % 5)).into_bytes()),
    }
}

#[test]
fn a_journal_the_go_engine_wrote_opens_reads_and_continues() {
    let store = std::env::temp_dir().join(format!("dost-go-journal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&store);
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join("journal.v1"), JOURNAL).unwrap();

    let ctx = Context::background();
    let mut nodes = Slice::default();
    nodes.set(vec!["a".to_string()]);
    let config = Config {
        node: "a".into(),
        nodes,
        topics: Some(vec![("events".to_string(), 1)]),
    };
    let p = Partition {
        topic: "events".into(),
        number: 0,
    };

    let n = Node::open(&store, &config).unwrap();
    assert_eq!(dump(&n, &ctx, &p), WANT);
    assert!(n.read(&ctx, &p, 4, false).is_err(), "retained record");
    // The same ID and content keeps its offset; a new message follows the last one Go wrote.
    assert_eq!(n.publish(&ctx, "events", message(7)).unwrap().offset, 7);
    assert_eq!(n.publish(&ctx, "events", message(35)).unwrap().offset, 35);
    n.commit(&ctx, &p, "g", 15, Some(br#"{"i":15}"#)).unwrap();
    n.close().unwrap();

    let n = Node::open(&store, &config).unwrap();
    assert_eq!(n.position(&ctx, &p, "g").unwrap().next, 16);
    assert_eq!(n.read(&ctx, &p, 35, false).unwrap().id, "id-35");
    n.close().unwrap();
    std::fs::remove_dir_all(&store).unwrap();
}
