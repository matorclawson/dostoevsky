use dostoevsky_memory::vault18::Vault;
use std::io::Read;
use std::{env, io, path::Path, time::Instant};
fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().collect();
    let vault = Vault::open(Path::new(&args[1]))?;
    let size: usize = args[3].parse().unwrap();
    if !matches!(size, 1 | 32 | 512 | 1024) {
        return Err(io::Error::other("invalid batch"));
    }
    let nrows: usize = if size >= 512 { 135168 } else { 4096 };
    let mut file = std::fs::File::open(&args[2])?;
    if file.metadata()?.len() != (2 * nrows * 128) as u64 {
        return Err(io::Error::other("invalid fixture length"));
    }
    let mut batch = vec![0; size * 128];
    let mode = env::var("PERSIST_OPTION").ok().map(|s| s == "1");
    let mut c = vault.compartment_with_persistence("bench", &[37; 32], mode)?;
    let mut seq = 0;

    for _ in 0..2 {
        let t = Instant::now();
        for _ in 0..nrows / size {
            file.read_exact(&mut batch)?;
            seq += 1;
            assert_eq!(c.put_many(&batch)?, seq);
        }
        c.flush()?;
        println!("{}", t.elapsed().as_nanos());
    }
    drop(c);
    let c = vault.compartment_with_persistence("bench", &[37; 32], mode)?;
    assert!(c.search("previous", 10)?.is_empty());
    for n in (0..nrows).step_by(nrows / 128) {
        assert_eq!(
            c.search(&format!("current item{n:05}"), 10)?,
            [format!("lab/doc/k{n:05}")]
        );
    }
    println!("verified {seq}");
    Ok(())
}
