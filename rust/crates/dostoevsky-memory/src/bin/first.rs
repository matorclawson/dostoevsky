#[cfg(not(target_os = "linux"))]
fn main() {}
#[cfg(target_os = "linux")]
mod linux {
    use dostoevsky_format::sha256;
    use dostoevsky_memory::index::segments::bundle::SnapshotFile;
    use std::{path::Path, time::Instant};
    pub fn run() -> Result<(), Box<dyn std::error::Error>> {
        let a = std::env::args().collect::<Vec<_>>();
        let mode = &a[3];
        let op = &a[4];
        let t = Instant::now();
        let mut s = SnapshotFile::open_probe(
            Path::new(&a[1]),
            Some(&a[2]),
            match mode.as_str() {
                "baseline" | "nocache" => 0,
                "lazy" => 16,
                _ => 1,
            },
            mode == "random",
        )?;
        let detail = a.get(6).is_some_and(|v| v == "detail");
        if detail {
            s.enable_timers()?;
        }
        let m = s.mount_configured(mode != "baseline" && mode != "pages")?;
        let open = t.elapsed().as_micros();
        if mode == "baseline" {
            m.warm_indexes()?
        }
        let q: &[&str] = match a.get(5).map(String::as_str) {
            Some("single") => &["item43"],
            Some("reverse") => &["item43", "original"],
            _ => &["original", "item43"],
        };
        if op == "body" {
            let id = format!("p/s/k43/r/{}/3", sha256::hex(&sha256::digest(b"original item43")));
            assert_eq!(m.read_checked(43, &id)?, b"doc\0original item43");
        } else {
            let page = if op == "history" {
                m.history(q, 10)?
            } else {
                m.live(q, 10)?
            };
            assert_eq!(page.results.len(), 1);
            assert_eq!(m.body(&page.results[0])?, b"original item43");
        }
        let total = t.elapsed().as_micros();
        if mode != "baseline" {
            assert_eq!(m.initialized(), (op == "history", op == "live"))
        }
        let [h, b, n, d, i] = s.stats();
        if detail {
            for x in s.detailed_trace() {
                print!("{x},")
            }
        } else if a.len() > 5 {
            for x in s.trace() {
                print!("{x},")
            }
        }
        println!("{open},{total},{h},{b},{n},{d},{i}");
        Ok(())
    }
}
#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    linux::run()
}
