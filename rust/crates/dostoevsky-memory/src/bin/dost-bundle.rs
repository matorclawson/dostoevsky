#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn main() {
    panic!("Linux only")
}
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        dostoevsky_memory::provenance::print(env!("CARGO_BIN_NAME"));
        return Ok(());
    }
    use dostoevsky_format::sha256;
    use dostoevsky_memory::index::segments::bundle::*;
    use std::{fs, path::Path, time::Instant};
    let args = std::env::args().collect::<Vec<_>>();
    if args.len() < 3 {
        return Err(
            "export DIR FILE STORE_ID GENERATION | inspect|verify|proof FILE [PIN] | live|history FILE PIN TERMS..."
                .into(),
        );
    }
    let path = Path::new(&args[2]);
    let start = Instant::now();
    if args[1] == "export" && args.len() == 6 {
        let root = export(path, Path::new(&args[3]), &args[4], args[5].parse()?)?;
        println!("root={root} export_ms={:.3}", start.elapsed().as_secs_f64() * 1000.);
        return Ok(());
    }
    let fd = || {
        if std::env::var_os("DOST_FD_LIMIT_TEST").is_some() {
            (0..4)
                .filter(|i| fs::read_link(format!("/proc/self/fd/{i}")).is_ok())
                .count()
        } else {
            dostoevsky_core::goos::read_dir(std::path::Path::new(if cfg!(target_os = "macos") {
                "/dev/fd"
            } else {
                "/proc/self/fd"
            }))
            .unwrap()
            .len()
        }
    };
    let before = fd();
    let s = SnapshotFile::open_readonly(path, args.get(3).map(String::as_str))?;
    println!(
        "open_ms={:.3} root={} cut={} store={} generation={}",
        start.elapsed().as_secs_f64() * 1000.,
        s.root(),
        s.cut(),
        s.store_id(),
        s.generation()
    );
    let now = Instant::now();
    match args[1].as_str() {
        "verify" => {
            s.verify_all()?;
            println!("verify_ms={:.3}", now.elapsed().as_secs_f64() * 1000.)
        }
        "inspect" => (),
        "proof" | "live" | "history" => {
            let m = s.mount()?;
            println!(
                "mount_ms={:.3} fd_delta={}",
                now.elapsed().as_secs_f64() * 1000.,
                fd() - before
            );
            assert_eq!(fd(), before + 1);
            if args[1] == "proof" {
                for (i, word) in [(43, "original"), (42, "replacement"), (1_999_999, "original")] {
                    let term = format!("item{i}");
                    let q = [word, &term];
                    for mode in ["history", "live"] {
                        let t = Instant::now();
                        let page = if mode == "history" {
                            m.history(&q, 10)?
                        } else {
                            m.live(&q, 10)?
                        };
                        assert_eq!(page.results.len(), 1);
                        let h = &page.results[0];
                        assert_eq!(h.key, format!("p/s/k{i}"));
                        assert_eq!(m.body(h)?, format!("{word} {term}").as_bytes());
                        println!(
                            "mode={mode} query={q:?} offset={} checked_us={}",
                            h.offset,
                            t.elapsed().as_micros()
                        );
                    }
                }
                assert!(m.history(&["original", "item42"], 10)?.results.is_empty());
                assert!(m.live(&["original", "item42"], 10)?.results.is_empty());
                let id = format!("p/s/k42/r/{}/3", sha256::hex(&sha256::digest(b"original item42")));
                assert_eq!(m.read_checked(42, &id)?, b"doc\0original item42");
                assert!(m.read_checked(43, &id).is_err());
                assert_eq!(fd(), before + 1);
                println!("superseded=hidden prior_body=verified wrong_locator=rejected fd_delta=1");
            } else {
                let q = args
                    .get(4..)
                    .ok_or("provide digest and terms")?
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                let page = if args[1] == "live" {
                    m.live(&q, 100)?
                } else {
                    m.history(&q, 100)?
                };
                for h in page.results {
                    println!("{} {} {:?}", h.offset, h.key, String::from_utf8_lossy(&m.body(&h)?));
                }
            }
        }
        _ => return Err("unknown operation".into()),
    }
    Ok(())
}
