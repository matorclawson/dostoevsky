//! Every test of the server and command crates calls `testing::limit()` in its first line.
//!
//! The notes say so, and a test that came without the line would wait with no limit and be found by nobody:
//! here the sources of the two crates are read for it.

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

/// The tests of a source whose first line is not the limit: the number of the line each begins at, and its
/// name. A test begins at `#[test]`; its body begins after the first line from there that ends with `{`.
fn without_the_line(text: &str) -> Vec<(usize, String)> {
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
        let first = lines.get(opens + 1).map_or("", |l| l.trim());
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
        for (number, name) in without_the_line(&text) {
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
fn a_test_without_the_line_is_found_and_one_with_it_is_not() {
    let with = "#[test]\nfn one() {\n    testing::limit();\n}\n";
    assert!(without_the_line(with).is_empty());
    let in_a_module = "    #[test]\n    fn two() {\n        crate::testing::limit();\n    }\n";
    assert!(without_the_line(in_a_module).is_empty());
    let without = "#[test]\nfn three() {\n    let x = 1;\n    testing::limit();\n}\n";
    assert_eq!(without_the_line(without), vec![(1, "three".to_string())]);
    let long = "#[test]\n#[cfg(unix)]\nfn four(\n) {\n    work();\n}\n";
    assert_eq!(without_the_line(long), vec![(1, "four".to_string())]);
}
