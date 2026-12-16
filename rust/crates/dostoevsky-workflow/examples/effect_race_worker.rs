//! Isolated concurrent entitlement probe; not a production worker.
use dostoevsky_workflow::store::{PreparedEffect, Step, Store, Task};
use std::{path::Path, process::{Command, Stdio}, sync::{Arc, Barrier}, thread};

fn race(store: Arc<Store>, task: &Task, provider: &str, fixture: &str, payload_path: &str) -> Vec<String> {
    let barrier = Arc::new(Barrier::new(3));
    let mut workers = Vec::new();
    for _ in 0..2 {
        let (store, task, barrier) = (store.clone(), task.clone(), barrier.clone());
        let (provider, fixture, payload_path) = (provider.to_owned(), fixture.to_owned(), payload_path.to_owned());
        workers.push(thread::spawn(move || {
            let payload = std::fs::read(&payload_path).unwrap();
            barrier.wait();
            match store.prepare_effect(&task, "op", &payload).unwrap() {
                PreparedEffect::Dispatch => {
                    let status = Command::new("python3").arg(fixture).arg("--ledger-dir").arg(provider)
                        .arg("invoke").arg("--operation").arg("op").arg("--payload-file").arg(payload_path)
                        .stdout(Stdio::null()).status().unwrap();
                    assert!(status.success());
                    "dispatch".to_owned()
                }
                PreparedEffect::Existing(_) => "readback".to_owned(),
            }
        }));
    }
    barrier.wait();
    workers.into_iter().map(|worker| worker.join().unwrap()).collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 { return Err("usage: effect_race_worker STORE PROVIDER PAYLOAD".into()); }
    let fixture = std::env::var("FAKE_PROVIDER")?;
    let store = Arc::new(Store::open(Path::new(&args[1]))?);
    store.register("race-probe", 1, &[Step { kind: "activity".into(), name: "send".into(), attempts: 3, backoff_millis: 0 }])?;
    if !store.start_once("run", "race-probe", 1, "queue", b"{}", &[])? { return Err("store must be fresh".into()); }
    let task = store.poll("queue", 600_000)?.ok_or("no task")?;
    let first = race(store.clone(), &task, &args[2], &fixture, &args[3]);
    if first.iter().filter(|s| *s == "dispatch").count() != 1 { return Err("expected exactly one entitlement".into()); }
    store.close()?;
    let reopened = Arc::new(Store::open(Path::new(&args[1]))?);
    let second = race(reopened.clone(), &task, &args[2], &fixture, &args[3]);
    if second.iter().any(|s| s != "readback") { return Err("reopen granted another entitlement".into()); }
    reopened.close()?;
    println!("{{\"first\":{:?},\"reopened\":{:?}}}", first, second);
    Ok(())
}
