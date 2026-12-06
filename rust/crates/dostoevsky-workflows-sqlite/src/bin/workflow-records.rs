//! Prints every record of a workflow SQLite file as JSON: `[[table, sha256], ...]`.

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let (Some(path), None) = (arguments.next(), arguments.next()) else {
        eprintln!("usage: workflow-records PATH");
        return ExitCode::from(2);
    };
    match dostoevsky_workflows_sqlite::records(path.as_ref()) {
        Ok(records) => {
            let rows: Vec<[String; 2]> = records.into_iter().map(|r| [r.table, r.sha256]).collect();
            println!("{}", serde_json::json!(rows));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("workflow-records: {e}");
            ExitCode::FAILURE
        }
    }
}
