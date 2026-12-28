use aws_lc_rs::{
    aead::{self, Aad, LessSafeKey, Nonce, UnboundKey},
    digest, hkdf,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{self},
    os::unix::fs::{FileExt, OpenOptionsExt},
    time::Instant,
};
type Key = [u8; 32];
type Salt = [u8; 16];
type R<T> = io::Result<T>;
fn bad() -> io::Error {
    io::Error::other("invalid or unavailable experimental object")
}
fn random<const N: usize>() -> R<[u8; N]> {
    let mut a = [0; N];
    SystemRandom::new().fill(&mut a).map_err(|_| bad())?;
    Ok(a)
}
fn hash(data: &[u8]) -> Key {
    digest::digest(&digest::SHA256, data).as_ref().try_into().unwrap()
}
/// `hash` of the two pieces joined, without joining them.
fn hash_two(a: &[u8], b: &[u8]) -> Key {
    let mut c = digest::Context::new(&digest::SHA256);
    c.update(a);
    c.update(b);
    c.finish().as_ref().try_into().unwrap()
}
fn derive(k: &Key, s: &Salt, domain: &[u8]) -> R<Key> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, s).extract(k);
    let mut buf = [0; 32];
    prk.expand(&[domain], hkdf::HKDF_SHA256)
        .map_err(|_| bad())?
        .fill(&mut buf)
        .map_err(|_| bad())?;
    Ok(buf)
}
fn cipher(k: &Key, s: &Salt, d: &[u8]) -> R<LessSafeKey> {
    Ok(LessSafeKey::new(
        UnboundKey::new(&aead::AES_256_GCM_SIV, &derive(k, s, d)?).map_err(|_| bad())?,
    ))
}
fn nonce(i: u64) -> Nonce {
    Nonce::assume_unique_for_key((i as u128).to_be_bytes()[4..].try_into().unwrap())
}
fn seal(k: &LessSafeKey, i: u64, a: &[u8], mut b: Vec<u8>) -> R<Vec<u8>> {
    k.seal_in_place_append_tag(nonce(i), Aad::from(a), &mut b)
        .map_err(|_| bad())?;
    Ok(b)
}
fn open(k: &LessSafeKey, i: u64, a: &[u8], mut b: Vec<u8>) -> R<Vec<u8>> {
    let n = k
        .open_in_place(nonce(i), Aad::from(a), &mut b)
        .map_err(|_| bad())?
        .len();
    b.truncate(n);
    Ok(b)
}
fn read(f: &File, pos: u64, n: usize) -> R<Vec<u8>> {
    let mut b = vec![0; n];
    f.read_exact_at(&mut b, pos)?;
    Ok(b)
}
fn u(b: &[u8]) -> u64 {
    u64::from_be_bytes(b[..8].try_into().unwrap())
}
fn pad(n: usize) -> R<usize> {
    if n < 2 {
        return Ok(n);
    }
    let e = n.ilog2();
    let bits = e.saturating_sub(e.ilog2() + 1);
    let mask = (1usize << bits) - 1;
    Ok(n.checked_add(mask).ok_or_else(bad)? & !mask)
}
