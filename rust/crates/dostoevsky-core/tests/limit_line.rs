//! Every test of the server and command crates calls `testing::limit()` in its first line.
//!
//! The notes say so, and a test that came without the line would wait with no limit and be found by nobody:
//! here the sources of the two crates are read for it. The node's tests of this crate take a turn they share,
//! and may take it before the limit, so that the wait for the turn is not counted: their source is read for
//! the limit in the first line, or in the second after the turn.

use std::path::{Path, PathBuf};

/// The crates whose every test takes the limit first.
const CRATES: [&str; 2] = ["dostoevsky-cli", "dostoevsky-server"];

fn sources(dir: &Path, into: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, into);
        } else if path.extension().is_some_and(|e| e == "rs") {
            into.push(path);
        }
    }
}

/// The line by which a test of the node takes its turn.
const TURN: &str = "let _turn = turn();";

/// The tests of a source whose first line is not the limit: the number of the line each begins at, and its
/// name. A test begins at `#[test]`; its body begins after the first line from there that ends with `{`. With
/// `after_a_turn`, a test whose first line takes the turn may have the limit in its second.
fn without_the_line(text: &str, after_a_turn: bool) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if line.trim() != "#[test]" {
            continue;
        }
        let Some(opens) = (at + 1..lines.len()).find(|&i| lines[i].trim_end().ends_with('{')) else {
            found.push((at + 1, "a test with no body".to_string()));
            continue;
        };
        let name = lines[at + 1..=opens]
            .iter()
            .find_map(|l| l.trim_start().strip_prefix("fn "))
            .map_or("a test with no name", |rest| rest.split('(').next().unwrap());
        let line = |at: usize| lines.get(at).map_or("", |l| l.trim());
        let first = if after_a_turn && line(opens + 1) == TURN {
            line(opens + 2)
        } else {
            line(opens + 1)
        };
        if first != "testing::limit();" && first != "crate::testing::limit();" {
            found.push((at + 1, name.to_string()));
        }
    }
    found
}

#[test]
fn every_test_of_the_server_and_command_crates_takes_the_limit_first() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let mut files = Vec::new();
    for name in CRATES {
        for part in ["src", "tests"] {
            let dir = crates.join(name).join(part);
            if dir.is_dir() {
                sources(&dir, &mut files);
            }
        }
    }
    files.sort();
    let mut tests = 0;
    let mut found = Vec::new();
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        tests += text.lines().filter(|l| l.trim() == "#[test]").count();
        for (number, name) in without_the_line(&text, false) {
            let path = file.strip_prefix(&crates).unwrap().display();
            found.push(format!("{path}:{number}: {name}"));
        }
    }
    assert!(tests > 80, "only {tests} tests were found under {}", crates.display());
    assert!(
        found.is_empty(),
        "tests whose first line is not testing::limit():\n{}",
        found.join("\n")
    );
}

#[test]
fn every_test_of_the_node_takes_the_limit_first_or_right_after_its_turn() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("node.rs");
    let text = std::fs::read_to_string(&file).unwrap();
    let tests = text.lines().filter(|l| l.trim() == "#[test]").count();
    assert!(tests > 5, "only {tests} tests were found in {}", file.display());
    let found: Vec<String> = without_the_line(&text, true)
        .into_iter()
        .map(|(number, name)| format!("tests/node.rs:{number}: {name}"))
        .collect();
    assert!(
        found.is_empty(),
        "tests whose limit is neither first nor right after the turn:\n{}",
        found.join("\n")
    );
}

#[test]
fn a_test_without_the_line_is_found_and_one_with_it_is_not() {
    let with = "#[test]\nfn one() {\n    testing::limit();\n}\n";
    assert!(without_the_line(with, false).is_empty());
    let in_a_module = "    #[test]\n    fn two() {\n        crate::testing::limit();\n    }\n";
    assert!(without_the_line(in_a_module, false).is_empty());
    let without = "#[test]\nfn three() {\n    let x = 1;\n    testing::limit();\n}\n";
    assert_eq!(without_the_line(without, false), vec![(1, "three".to_string())]);
    let long = "#[test]\n#[cfg(unix)]\nfn four(\n) {\n    work();\n}\n";
    assert_eq!(without_the_line(long, false), vec![(1, "four".to_string())]);
    // The turn before the limit: taken where it is allowed, and nowhere else; and nothing between the two.
    let turn = "#[test]\nfn five() {\n    let _turn = turn();\n    testing::limit();\n}\n";
    assert!(without_the_line(turn, true).is_empty());
    assert_eq!(without_the_line(turn, false), vec![(1, "five".to_string())]);
    let late = "#[test]\nfn six() {\n    let _turn = turn();\n    work();\n    testing::limit();\n}\n";
    assert_eq!(without_the_line(late, true), vec![(1, "six".to_string())]);
    assert!(without_the_line(with, true).is_empty());
}
