// A private instance per archive. No imports or filesystem access.
#![cfg_attr(target_arch = "wasm32", no_std)]
use aes_gcm_siv::{aead::AeadInPlace, Aes256GcmSiv, KeyInit};
#[cfg(target_arch = "wasm32")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}
// key[32], header[28], context[32], 4 reserved, page[16384]
static mut BUF: [u8; 16480] = [0; 16480];
#[no_mangle]
pub extern "C" fn buffer() -> *mut u8 {
    core::ptr::addr_of_mut!(BUF).cast()
}
#[no_mangle]
pub extern "C" fn init() -> i32 {
    let b = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };
    if b[..32] == [0; 32] || &b[32..40] != b"DOSTENC1" || b[40..44] != 1u32.to_le_bytes() {
        return -1;
    }
    let h = hkdf::Hkdf::<sha2::Sha256>::new(Some(&b[44..60]), &b[..32]);
    if h.expand(b"zeo.timeline/v5/page", &mut b[..32]).is_err() {
        return -1;
    }
    0
}
#[no_mangle]
pub extern "C" fn open_page(i: u32, s: u32) -> i32 {
    let b = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };
    let mut aad = [0; 72];
    aad[..28].copy_from_slice(&b[32..60]);
    aad[28..32].copy_from_slice(&s.to_le_bytes());
    aad[32..36].copy_from_slice(&i.to_le_bytes());
    if i > 0 {
        aad[40..].copy_from_slice(&b[60..92]);
    }
    let a = Aes256GcmSiv::new((&b[..32]).into());
    let (ct, tag) = b[96..].split_at_mut(16368);
    if a.decrypt_in_place_detached((&aad[28..40]).into(), &aad, ct, (&*tag).into())
        .is_err()
    {
        ct.fill(0);
        return -1;
    }
    let len = u32::from_le_bytes(ct[..4].try_into().unwrap()) as usize;
    if len > 16364 || ct[4 + len..].iter().any(|v| *v != 0) {
        return -1;
    }
    len as i32
}
#[no_mangle]
pub extern "C" fn bm25(n: f64, df: f64, avg: f64, tf: f64, dl: f64) -> f64 {
    libm::log(1.0 + (n - df + 0.5) / (df + 0.5)) * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * dl / avg))
}
// Consume the decrypted 16-byte posting records in place. Keep page and slot,
// replace tf and dl with the score. The caller copies just this posting span.
#[no_mangle]
pub extern "C" fn score_records(
    bytes: u32,
    start: u32,
    count: u32,
    n: u32,
    df: u32,
    avg: f64,
) -> i32 {
    let b = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };
    if bytes > 16352
        || bytes % 16 != 0
        || start % 16 != 0
        || start >= bytes
        || count == 0
        || count > (bytes - start) / 16
        || df < count
        || df > n
        || !avg.is_finite()
        || avg <= 0.0
    {
        return -1;
    }
    let a = 100 + start as usize;
    for rec in b[a..a + count as usize * 16].chunks_exact_mut(16) {
        let tf = u32::from_le_bytes(rec[8..12].try_into().unwrap());
        let dl = u32::from_le_bytes(rec[12..16].try_into().unwrap());
        if tf == 0 || tf > dl || rec[6] != 0 || rec[7] != 0 {
            return -1;
        }
        let score = bm25(n as f64, df as f64, avg, tf as f64, dl as f64);
        rec[8..16].copy_from_slice(&score.to_le_bytes());
    }
    0
}

// Single-owner instance. Input chunks occupy BUF[100..], digest replaces first 32 input bytes.
static mut HASH: Option<sha2::Sha256> = None;
#[no_mangle]
pub extern "C" fn term_hash(len:u32, first:u32, last:u32)->i32 {
    use sha2::Digest;
    if len>16364 {return -1}
    let b=unsafe{&mut *core::ptr::addr_of_mut!(BUF)};
    let slot=unsafe{&mut *core::ptr::addr_of_mut!(HASH)};
    if first!=0 {*slot=Some(sha2::Sha256::new());}
    let Some(h)=slot.as_mut() else{return -1};
    h.update(&b[100..100+len as usize]);
    if last!=0 {b[100..132].copy_from_slice(&slot.take().unwrap().finalize());}
    0
}

// Expand backwards to avoid overwriting unread compact rows.
#[no_mangle]
pub extern "C" fn batch(count:u32,width:u32,n:u32,df:u32,avg:f64)->i32{
    if count==0||count>256||df<count||df>n||!matches!(width,8|16)||!avg.is_finite()||avg<=0.0{return -1}
    let b=unsafe{&mut (&mut *core::ptr::addr_of_mut!(BUF))[100..]};
    let idf=libm::log(1.0+(n as f64-df as f64+0.5)/(df as f64+0.5));
    for i in (0..count as usize).rev(){
        let r=&b[i*width as usize..];
        let u=|j:usize|u32::from_le_bytes(r[j..j+4].try_into().unwrap());
        let (slot,f,d)=if width==8{(r[4] as u32,r[5] as u32,u16::from_le_bytes([r[6],r[7]]) as u32)}else{(u(4),u(8),u(12))};
        if slot>65535||f==0||f>d{return -1}
        let id=u(0) as f64*65536.0+slot as f64;
        let tf=f as f64;
        let score=idf*tf*2.2/(tf+1.2*(0.25+0.75*d as f64/avg));
        b[i*16..i*16+8].copy_from_slice(&id.to_le_bytes());
        b[i*16+8..i*16+16].copy_from_slice(&score.to_le_bytes());
    }
    0
}
