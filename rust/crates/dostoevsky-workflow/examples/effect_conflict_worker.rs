//! Conflicting payload race with an independently durable fake provider.
use dostoevsky_core::errors::Kind;
use dostoevsky_workflow::store::{PreparedEffect, Step, Store};
use std::{path::Path, process::{Command, Stdio}, sync::{Arc, Barrier}, thread};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 5 { return Err("usage: effect_conflict_worker STORE PROVIDER PAYLOAD_A PAYLOAD_B".into()); }
    let fixture = std::env::var("FAKE_PROVIDER")?;
    let store = Arc::new(Store::open(Path::new(&args[1]))?);
    store.register("conflict-probe", 1, &[Step { kind: "activity".into(), name: "send".into(), attempts: 3, backoff_millis: 0 }])?;
    if !store.start_once("run", "conflict-probe", 1, "queue", b"{}", &[])? { return Err("store must be fresh".into()); }
    let task = store.poll("queue", 600_000)?.ok_or("no task")?;
    let barrier = Arc::new(Barrier::new(3));
    let mut workers = Vec::new();
    for payload_path in [&args[3], &args[4]] {
        let (store, task, barrier) = (store.clone(), task.clone(), barrier.clone());
        let (provider, fixture, payload_path) = (args[2].clone(), fixture.clone(), payload_path.clone());
        workers.push(thread::spawn(move || {
            let payload = std::fs::read(&payload_path).unwrap();
            barrier.wait();
            match store.prepare_effect(&task, "op", &payload) {
                Ok(PreparedEffect::Dispatch) => {
                    let status = Command::new("python3").arg(fixture).arg("--ledger-dir").arg(provider)
                        .arg("invoke").arg("--operation").arg("op").arg("--payload-file").arg(&payload_path)
                        .stdout(Stdio::null()).status().unwrap();
                    assert!(status.success());
                    (payload_path, true)
                }
                Err(e) if e.is(Kind::Conflict) => (payload_path, false),
                other => panic!("unexpected prepare result: {other:?}"),
            }
        }));
    }
    barrier.wait();
    let results: Vec<_> = workers.into_iter().map(|worker| worker.join().unwrap()).collect();
    let winners: Vec<_> = results.iter().filter(|(_, won)| *won).collect();
    if winners.len() != 1 { return Err("expected one winner".into()); }
    let winner = &winners[0].0;
    let winning_payload = std::fs::read(winner)?;
    if store.effect(&task, "op")?.ok_or("missing intent")?.payload != winning_payload { return Err("winner differs from durable intent".into()); }
    store.close()?;
    let reopened = Store::open(Path::new(&args[1]))?;
    if reopened.effect(&task, "op")?.ok_or("missing reopened intent")?.payload != winning_payload { return Err("reopened intent changed".into()); }
    reopened.close()?;
    let verifier = std::env::var("FAKE_PROVIDER_VERIFIER")?;
    let status = Command::new("python3").arg(verifier).arg(&fixture).arg(&args[2]).arg("op").arg(winner)
        .stdout(Stdio::null()).status()?;
    if !status.success() { return Err("provider ledger does not match sole winner".into()); }
    println!("{{\"winner_index\":{},\"provider_calls\":1,\"reopened_matches\":true}}", if winner == &args[3] { 0 } else { 1 });
    Ok(())
}
