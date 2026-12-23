#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn main() {}
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        dostoevsky_memory::provenance::print(env!("CARGO_BIN_NAME"));
        return Ok(());
    }
    use dostoevsky_memory::index::segments::bundle::*;
    use std::{env, path::Path};
    let args = env::args().collect::<Vec<_>>();
    let root = Path::new(&args[2]);
    let native = root.join("store");
    if args[1] == "fixture" {
        let mut w = LiveStore::open(&native)?;
        w.seed_fixture(args[3].parse()?)?;
        println!("{}", w.logical_uri("team", 0)?);
        return Ok(());
    }
    if args[1] == "seed" {
        let mut w = LiveStore::open(&native)?;
        let mut b = vec![b' '; 262144];
        for i in 0..256u64 {
            b[..8].copy_from_slice(format!("{i:08}").as_bytes());
            w.put_auto(&format!("k{i}"), &b, Some(1), "doc")?;
        }
        w.flush()?;
        return Ok(());
    }
    if args[1] == "freeze" {
        let mut w = LiveStore::open(root)?;
        let start = std::time::Instant::now();
        w.flush()?;
        let flush = start.elapsed();
        let ticket = w.freeze_export()?;
        let elapsed = start.elapsed();
        println!(
            "flush_ms={:.4} settled_freeze_ms={:.4} inclusive_ms={:.4}",
            flush.as_secs_f64() * 1000.,
            (elapsed - flush).as_secs_f64() * 1000.,
            elapsed.as_secs_f64() * 1000.
        );
        let out = args[3].clone();
        let task = std::thread::spawn(move || ticket.export(Path::new(&out), "team", 2));
        if args.get(4).is_some_and(|s| s == "append-test") {
            let i = w.put_auto("aftercut", b"postcapture", None, "doc")?;
            println!("excluded_offset={i} overlap={}", !task.is_finished());
            w.flush()?;
            assert!(!task.is_finished());
            println!("concurrent_flush=ok");
        }
        let pin = task.join().unwrap()?;
        let db = SnapshotFile::open_readonly(Path::new(&args[3]), Some(&pin))?;
        println!(
            "cut={} pin={pin} total_s={:.3}",
            db.cut(),
            start.elapsed().as_secs_f64()
        );
        if args.get(4).is_some_and(|s| s == "append-test") {
            assert!(db.mount()?.live(&["postcapture"], 1)?.results.is_empty());
        }
        return Ok(());
    }
    let file = root.join("first.dost");
    if args[1] == "planner" {
        let mut w = LiveStore::open(&native)?;
        w.put_auto("delivery", b"Send reports on Friday", Some(3), "doc")?;
        let pin = w.export(&file, "team", 1)?;
        let m = SnapshotFile::open_readonly(&file, Some(&pin))?.mount()?;
        println!("{}", m.uri(&m.live(&["friday"], 1)?.results[0]));
        return Ok(());
    }
    let uri = &args[3];
    let origin = SnapshotFile::open_readonly(&file, Some(&args[4]))?.mount()?;
    let mut w = LiveStore::open(&native)?;
    let mut monday = String::new();
    for (i, (key, b, o, want)) in [
        ("", "", 0, FreshnessState::Current),
        ("delivery", "Send reports on Monday", 4, FreshnessState::Superseded),
        (
            "delivery",
            "Send reports on Tuesday",
            4,
            FreshnessState::SupersededIntoTie,
        ),
        (
            "cancel1",
            "---\nsupersedes_offset: 1\n---\nwithdraw",
            1,
            FreshnessState::Superseded,
        ),
        (
            "cancel2",
            "---\nsupersedes_offset: 2\n---\nwithdraw",
            1,
            FreshnessState::RetractedEmpty,
        ),
        ("delivery", "late Friday retry", 3, FreshnessState::RetractedEmpty),
    ]
    .into_iter()
    .enumerate()
    {
        if i > 0 {
            w.put_auto(key, b.as_bytes(), Some(o), "doc")?;
        }
        let x = w.inspect_uri("team", &origin, uri)?;
        assert_eq!(x.state, want);
        let path = root.join(format!("g{i}.dost"));
        let pin = w.export(&path, "team", i as u64 + 2)?;
        let now = SnapshotFile::open_readonly(&path, Some(&pin))?.mount()?;
        let y = now.inspect_uri(&origin, uri)?;
        assert_eq!(x.checked_cut, y.checked_cut);
        assert_eq!(y.state, want);
        assert_eq!(y.winners.len(), now.live(&["reports"], 10)?.results.len());
        if i == 1 {
            monday = y.winners[0].uri.clone().unwrap();
        }
        if i == 2 {
            let prev = SnapshotFile::open_readonly(
                &root.join("g1.dost"),
                Some(monday.split_once('@').unwrap().1.split('/').next().unwrap()),
            )?
            .mount()?;
            assert_eq!(now.inspect_uri(&prev, &monday)?.state, FreshnessState::ConflictedTie);
        }
        let decision = if y.winners.len() == 1 {
            String::from_utf8(now.deref_uri(y.winners[0].uri.as_ref().unwrap())?)?
        } else {
            "WITHHOLD".into()
        };
        println!(
            "step={i} state={:?} winners={} H={} decision={decision}",
            y.state,
            y.winners.len(),
            y.high_water
        );
    }
    Ok(())
}
