//! Replays `rust/testdata/json-errors-go.txt`: texts that are not JSON, or that do not bind to a journal entry or
//! to a `Config`, with the words of Go's `json.Unmarshal` for each. Rust must say the same.

use dostoevsky_core::entry::{Config, Entry};
use dostoevsky_format::gojson;

fn unhex(field: &str) -> Vec<u8> {
    let hex = field
        .strip_prefix('-')
        .and_then(|f| f.strip_suffix('-'))
        .expect("a hex field");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect()
}

#[test]
fn json_errors_have_go_s_words() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/json-errors-go.txt");
    let text = std::fs::read_to_string(path).unwrap();
    let (mut any, mut entries, mut configs, mut refused, mut wrong) = (0, 0, 0, 0, 0);
    let mut differing = std::collections::BTreeSet::new();
    for (row, line) in text.lines().filter(|l| !l.starts_with('#')).enumerate() {
        let f: Vec<&str> = line.split(' ').collect();
        let input = unhex(f[1]);
        let got = match f[0] {
            "A" => {
                any += 1;
                gojson::unmarshal(&input).err()
            }
            "E" => {
                entries += 1;
                Entry::unmarshal(&input).err()
            }
            "C" => {
                configs += 1;
                Config::from_json(&input).err()
            }
            other => panic!("row {row}: {other}"),
        };
        let want = match f[2] {
            "ok" => None,
            said => Some(String::from_utf8(unhex(said)).unwrap()),
        };
        refused += usize::from(want.is_some());
        if got != want {
            let shape = |t: &Option<String>| t.clone().map(|t| t.chars().skip(22).collect::<String>());
            if differing.insert((shape(&got), shape(&want))) {
                eprintln!(
                    "row {row}: {} {:?}\n  rust {got:?}\n  go   {want:?}",
                    f[0],
                    String::from_utf8_lossy(&input)
                );
            }
            wrong += 1;
        }
    }
    assert_eq!(wrong, 0, "rows on which Rust's words are not Go's");
    println!("{any} texts, {entries} entries, {configs} configs; {refused} refused, each in Go's words");
    assert!(any >= 13_503 && entries >= 571 && configs >= 112 && refused >= 12_000);
}
