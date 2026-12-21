//! Executable identity for independent release receipts.
use dostoevsky_format::sha256;
fn build_id(b: &[u8]) -> Option<String> {
    let word = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize);
    let long = |i: usize| Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?) as usize);
    if b.starts_with(b"\x7fELF\x02\x01") {
        let stride = word(54)? & 65535;
        for j in 0..word(56)? & 65535 {
            let p = long(32)? + stride * j;
            if word(p)? != 4 {
                continue;
            }
            let mut at = long(p + 8)?;
            let end = at + long(p + 32)?;
            while at + 12 <= end {
                let n = word(at)?;
                let m = word(at + 4)?;
                let desc = at + 12 + ((n + 3) & !3);
                if word(at + 8)? == 3 && b.get(at + 12..at + 12 + n)? == b"GNU\0" {
                    return Some(hex(b.get(desc..desc + m)?));
                }
                at = desc + ((m + 3) & !3);
            }
        }
    } else if word(0)? == 0xfeedfacf {
        let mut pos = 32;
        for _ in 0..word(16)? {
            if word(pos)? == 27 {
                return Some(hex(b.get(pos + 8..pos + 24)?));
            }
            pos += word(pos + 4)?;
        }
    }
    None
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|v| format!("{v:02x}")).collect()
}
pub fn print(app: &str) {
    #[cfg(target_os = "linux")]
    let exe = std::fs::read("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let exe = std::env::current_exe().and_then(std::fs::read);
    let b = exe.expect("read executable for provenance");
    println!(
        "app={app} release_tag={} git_commit={} target={} binary_sha256={} build_id={} pkg_ver={}",
        env!("DOST_RELEASE_TAG"),
        env!("DOST_GIT_SHA"),
        env!("DOST_TARGET"),
        sha256::hex(&sha256::digest(&b)),
        build_id(&b).as_deref().unwrap_or("absent"),
        env!("CARGO_PKG_VERSION")
    );
}
#[cfg(all(feature = "experimental-v42", any(target_os = "linux", target_os = "macos")))]
pub fn peak_bytes() -> std::io::Result<u64> {
    let mut usage = std::mem::MaybeUninit::uninit();
    // SAFETY: getrusage fills the entire provided struct on success.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let rss = unsafe { usage.assume_init() }.ru_maxrss as u64;
    Ok(if cfg!(target_os = "macos") { rss } else { rss * 1024 })
}
