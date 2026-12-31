use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM_SIV};
use std::io::{self, Read, Write};
mod timeline;
fn main() -> io::Result<()> {
    if std::env::args_os().len() > 1 {
        return timeline::run();
    }
    seal(io::stdin().lock(), io::stdout().lock())
}
fn seal(mut src: impl Read, mut dst: impl Write) -> io::Result<()> {
    let mut master = [0; 32];
    src.read_exact(&mut master)?;
    let mut h = [0; 28];
    src.read_exact(&mut h)?;
    let mut ctx = [0; 32];
    src.read_exact(&mut ctx)?;
    assert!(master != [0; 32] && &h[..8] == b"DOSTENC1" && h[8..12] == 1u32.to_le_bytes());
    let mut k = [0; 32];
    hkdf::Hkdf::<sha2::Sha256>::new(Some(&h[12..]), &master)
        .expand(b"zeo.timeline/v5/page", &mut k)
        .unwrap();
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM_SIV, &k).unwrap());
    dst.write_all(&h)?;
    let mut count = [0; 4];
    src.read_exact(&mut count)?;
    assert!(u32::from_le_bytes(count) > 0);
    for i in 0..u32::from_le_bytes(count) {
        let mut s = [0; 4];
        src.read_exact(&mut s)?;
        let mut nonce = [0; 12];
        nonce[..4].copy_from_slice(&s);
        nonce[4..8].copy_from_slice(&i.to_le_bytes());
        let mut aad = [0; 72];
        aad[..28].copy_from_slice(&h);
        aad[28..40].copy_from_slice(&nonce);
        if i > 0 {
            aad[40..].copy_from_slice(&ctx)
        }
        let mut buf = [0; 16368];
        src.read_exact(&mut buf)?;
        let n = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
        let section = u32::from_le_bytes(s);
        assert!(
            n <= 16364
                && section <= 5
                && (section == 0) == (i == 0)
                && buf[4 + n..].iter().all(|x| *x == 0)
        );
        let tag = key
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                &mut buf,
            )
            .unwrap();
        dst.write_all(&buf)?;
        dst.write_all(tag.as_ref())?;
    }
    assert_eq!(src.read(&mut [0])?, 0);
    dst.flush()
}
