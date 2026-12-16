//! Isolated process adapter for tests/workflow_adoption/crash_probe.py. Not a production worker.
use dostoevsky_workflow::store::{PreparedEffect, Step, Store, Task};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

fn arg(args: &[String], name: &str) -> String {
    let pos = args.iter().position(|item| item == name).unwrap_or_else(|| panic!("missing {name}"));
    args.get(pos + 1).unwrap_or_else(|| panic!("missing value for {name}")).clone()
}

fn barrier(point: &str, wanted: &str) {
    if point == wanted {
        println!("{{\"barrier\":\"{point}\"}}");
        std::io::stdout().flush().unwrap();
        loop { std::thread::park(); }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).expect("missing mode").as_str();
    let directory = arg(&args, "--store");
    let provider = arg(&args, "--provider");
    let operation = arg(&args, "--operation");
    let payload_path = arg(&args, "--payload-file");
    let store = Store::open(Path::new(&directory))?;
    match mode {
        "run" => {
            let pause = arg(&args, "--pause-at");
            store.register("crash-probe", 1, &[Step { kind: "activity".into(), name: "send".into(), attempts: 3, backoff_millis: 0 }])?;
            if !store.start_once("run", "crash-probe", 1, "queue", b"{}", &[])? { return Err("store must be fresh".into()); }
            let task = store.poll("queue", 2000)?.ok_or("no task")?;
            let payload = std::fs::read(&payload_path)?;
            barrier("before-intent", &pause);
            if store.prepare_effect(&task, &operation, &payload)? != PreparedEffect::Dispatch { return Err("missing dispatch entitlement".into()); }
            barrier("after-intent", &pause);
            let fixture = std::env::var("FAKE_PROVIDER")?;
            let status = Command::new("python3").arg(fixture).arg("--ledger-dir").arg(provider)
                .arg("invoke").arg("--operation").arg(&operation).arg("--payload-file").arg(&payload_path)
                .stdout(Stdio::null()).status()?;
            if !status.success() { return Err("provider failed".into()); }
            barrier("after-dispatch", &pause);
            store.complete_effect(&task, &operation, b"fixture-receipt")?;
            barrier("after-completion", &pause);
            return Err("requested barrier was not reached".into());
        }
        "inspect" => {
            let identity = Task { run: "run".into(), step: 0, ..Task::default() };
            let state = match store.effect(&identity, &operation)? {
                None => "absent",
                Some(effect) if effect.completion.is_none() => "pending",
                Some(_) => "complete",
            };
            store.close()?;
            println!("{{\"state\":\"{state}\"}}");
        }
        "reconcile" => {
            // Only this isolated fake-provider verifier is an authority in this fixture.
            std::thread::sleep(Duration::from_millis(2200));
            let task = store.poll("queue", 2000)?.ok_or("no reconciliation lease")?;
            let payload = std::fs::read(&payload_path)?;
            let pending = store.pending_effects(&task)?;
            if !pending.iter().any(|(name, effect)| name == &operation && effect.payload == payload) {
                return Err("pending intent does not match operation and payload".into());
            }
            let fixture = std::env::var("FAKE_PROVIDER")?;
            let verifier = std::env::var("FAKE_PROVIDER_VERIFIER")?;
            let output = Command::new("python3").arg(verifier).arg(fixture).arg(&provider)
                .arg(&operation).arg(&payload_path).output()?;
            if !output.status.success() { return Err("provider evidence unavailable or inconclusive".into()); }
            store.complete_effect(&task, &operation, &output.stdout)?;
            store.close()?;
            println!("{{\"reconciled\":true}}");
        }
        "fresh" => {
            // This mode is only for the pre-intent crash: it requires a newly granted entitlement.
            std::thread::sleep(Duration::from_millis(2200));
            let task = store.poll("queue", 2000)?.ok_or("no fresh lease")?;
            let payload = std::fs::read(&payload_path)?;
            if store.prepare_effect(&task, &operation, &payload)? != PreparedEffect::Dispatch {
                return Err("fresh attempt did not receive entitlement".into());
            }
            let fixture = std::env::var("FAKE_PROVIDER")?;
            let status = Command::new("python3").arg(fixture).arg("--ledger-dir").arg(&provider)
                .arg("invoke").arg("--operation").arg(&operation).arg("--payload-file").arg(&payload_path)
                .stdout(Stdio::null()).status()?;
            if !status.success() { return Err("provider failed".into()); }
            store.complete_effect(&task, &operation, b"fixture-receipt")?;
            store.close()?;
            println!("{{\"fresh_completed\":true}}");
        }
        "retry-completion" => {
            std::thread::sleep(Duration::from_millis(2200));
            let task = store.poll("queue", 2000)?.ok_or("no retry lease")?;
            store.complete_effect(&task, &operation, b"fixture-receipt")?;
            let rejected = store.complete_effect(&task, &operation, b"different-receipt")
                .expect_err("divergent completion must conflict");
            if !rejected.is(dostoevsky_core::errors::Kind::Conflict) {
                return Err("divergent completion returned a different error".into());
            }
            store.close()?;
            println!("{{\"retry_checked\":true}}");
        }
        "verify-completion" => {
            let fixture = std::env::var("FAKE_PROVIDER")?;
            let verifier = std::env::var("FAKE_PROVIDER_VERIFIER")?;
            let output = Command::new("python3").arg(verifier).arg(fixture).arg(&provider)
                .arg(&operation).arg(&payload_path).output()?;
            if !output.status.success() { return Err("provider evidence unavailable or inconclusive".into()); }
            let identity = Task { run: "run".into(), step: 0, ..Task::default() };
            let effect = store.effect(&identity, &operation)?.ok_or("missing effect")?;
            if effect.payload != std::fs::read(&payload_path)? || effect.completion.as_deref() != Some(output.stdout.as_slice()) {
                return Err("stored completion differs from provider evidence".into());
            }
            store.close()?;
            println!("{{\"evidence_verified\":true}}");
        }
        "resume" => {
            // This is a real replacement lease; pending intents are deliberately held.
            std::thread::sleep(Duration::from_millis(2200));
            let task = store.poll("queue", 2000)?.ok_or("no replacement lease")?;
            let pending = store.pending_effects(&task)?;
            for (name, effect) in pending {
                match store.prepare_effect(&task, &name, &effect.payload)? {
                    PreparedEffect::Existing(readback) if readback == effect => {}
                    _ => return Err("repeated pending intent granted dispatch or changed readback".into()),
                }
            }
            store.close()?;
            println!("{{\"resumed\":true}}");
        }
        _ => return Err("unknown mode".into()),
    }
    Ok(())
}
