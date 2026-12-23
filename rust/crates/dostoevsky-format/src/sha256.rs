//! SHA-256 (FIPS 180-4). Used by the wire handshake, which compares token digests, and by the fixed random source of
//! the test seam. `rust/DEPS.md` records that the `sha2` crate replaces this file.

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
    0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
    0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
    0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
        w[i] = u32::from_be_bytes(*word);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let t1 = h
            .wrapping_add(s1)
            .wrapping_add((e & f) ^ (!e & g))
            .wrapping_add(K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let t2 = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
        (h, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *s = s.wrapping_add(v);
    }
}

const START: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// A digest taken a piece at a time. Go's `sha256.New()`: `write` adds bytes, and `sum` gives the digest of what
/// was written so far without ending it.
#[derive(Debug, Clone)]
pub struct Hasher {
    accelerated: bool,
    state: [u32; 8],
    /// The bytes written that do not yet fill a block.
    pending: Vec<u8>,
    written: u64,
}

impl Default for Hasher {
    fn default() -> Hasher {
        Hasher::new()
    }
}

impl Hasher {
    pub fn new() -> Hasher {
        Hasher {
            state: START,
            accelerated: false,
            pending: Vec::with_capacity(64),
            written: 0,
        }
    }

    pub fn write(&mut self, mut input: &[u8]) {
        self.written += input.len() as u64;
        if !self.pending.is_empty() {
            let take = input.len().min(64 - self.pending.len());
            self.pending.extend_from_slice(&input[..take]);
            input = &input[take..];
            if self.pending.len() < 64 {
                return;
            }
            let block: [u8; 64] = self.pending[..].try_into().expect("a whole block");
            dispatch(self.accelerated, &mut self.state, &block);
            self.pending.clear();
        }
        let (blocks, rest) = input.as_chunks::<64>();
        for block in blocks {
            dispatch(self.accelerated, &mut self.state, block);
        }
        self.pending.extend_from_slice(rest);
    }

    pub fn sum(&self) -> [u8; 32] {
        let mut state = self.state;
        let mut tail = self.pending.clone();
        tail.push(0x80);
        while tail.len() % 64 != 56 {
            tail.push(0);
        }
        tail.extend_from_slice(&(self.written * 8).to_be_bytes());
        for block in tail.as_chunks::<64>().0 {
            dispatch(self.accelerated, &mut state, block);
        }
        let mut out = [0u8; 32];
        for (o, s) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
            *o = s.to_be_bytes();
        }
        out
    }
}

pub fn digest(input: &[u8]) -> [u8; 32] {
    let mut h = Hasher::new();
    h.write(input);
    h.sum()
}

/// Lower-case hexadecimal, for tests and receipts.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Hasher {
    /// Opt-in for the journal chain. The ordinary hasher remains the replay oracle.
    pub fn accelerated() -> Self {
        #[cfg(target_arch = "x86_64")]
        return Self {
            accelerated: is_x86_feature_detected!("sha")
                && is_x86_feature_detected!("ssse3")
                && is_x86_feature_detected!("sse4.1"),
            ..Self::new()
        };
        #[cfg(not(target_arch = "x86_64"))]
        Self::new()
    }
}
fn dispatch(_fast: bool, state: &mut [u32; 8], block: &[u8; 64]) {
    #[cfg(target_arch = "x86_64")]
    if _fast {
        // SAFETY: the only constructor setting the private flag checks all three features.
        return unsafe { sha_block(state, block) };
    }
    compress(state, block)
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sha,ssse3,sse4.1")]
unsafe fn sha_block(s: &mut [u32; 8], block: &[u8; 64]) {
    use std::arch::x86_64::*;
    // SHA256RNDS2 uses high-to-low ABEF and CDGH, interchanged after two rounds.
    let mut a = _mm_set_epi32(s[0] as i32, s[1] as i32, s[4] as i32, s[5] as i32);
    let mut c = _mm_set_epi32(s[2] as i32, s[3] as i32, s[6] as i32, s[7] as i32);
    let mut w = [_mm_setzero_si128(); 4];
    for (dst, src) in w.iter_mut().zip(block.as_chunks::<16>().0) {
        let v = src.as_chunks::<4>().0;
        *dst = _mm_set_epi32(
            i32::from_be_bytes(v[3]),
            i32::from_be_bytes(v[2]),
            i32::from_be_bytes(v[1]),
            i32::from_be_bytes(v[0]),
        );
    }
    for (g, k) in K.as_chunks::<4>().0.iter().enumerate() {
        let i = g % 4;
        if g >= 4 {
            let x = _mm_sha256msg1_epu32(w[i], w[(i + 1) % 4]);
            let last = w[(i + 3) % 4];
            let y = _mm_alignr_epi8::<4>(last, w[(i + 2) % 4]);
            w[i] = _mm_sha256msg2_epu32(_mm_add_epi32(x, y), last);
        }
        let t = _mm_add_epi32(w[i], _mm_set_epi32(k[3] as i32, k[2] as i32, k[1] as i32, k[0] as i32));
        c = _mm_sha256rnds2_epu32(c, a, t);
        a = _mm_sha256rnds2_epu32(a, c, _mm_shuffle_epi32::<14>(t));
    }
    for (dst, x) in s.iter_mut().zip([
        _mm_extract_epi32::<3>(a),
        _mm_extract_epi32::<2>(a),
        _mm_extract_epi32::<3>(c),
        _mm_extract_epi32::<2>(c),
        _mm_extract_epi32::<1>(a),
        _mm_extract_epi32::<0>(a),
        _mm_extract_epi32::<1>(c),
        _mm_extract_epi32::<0>(c),
    ]) {
        *dst = dst.wrapping_add(x as u32)
    }
}
#[test]
fn accelerated_matches_replay() {
    let data: Vec<_> = (0..4097).map(|i| (i * 37) as u8).collect();
    for n in (0..257).chain([511, 512, 4096, 4097]) {
        for width in [1, 13, 64, 133, 4097] {
            let mut h = Hasher::accelerated();
            for chunk in data[..n].chunks(width) {
                h.write(chunk)
            }
            assert_eq!(h.sum(), digest(&data[..n]));
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn a_digest_taken_in_pieces_is_the_digest_of_the_whole() {
        let text: Vec<u8> = (0..1000u32).map(|i| (i * 7 + 3) as u8).collect();
        for step in [1, 3, 55, 56, 63, 64, 65, 127, 128, 999] {
            let mut h = super::Hasher::new();
            for piece in text.chunks(step) {
                h.write(piece);
                let _ = h.sum();
            }
            assert_eq!(h.sum(), super::digest(&text), "pieces of {step}");
        }
    }

    use super::*;

    #[test]
    fn standard_vectors() {
        assert_eq!(
            hex(&digest(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&digest(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            hex(&digest(&vec![b'a'; 1_000_000])),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    /// Every padding boundary, against digests computed with another implementation (Python's hashlib).
    #[test]
    fn lengths_around_the_block_size() {
        let want = include_str!("../testdata/sha256-lengths.txt");
        let mut seen = 0;
        for line in want.lines().filter(|l| !l.starts_with('#')) {
            let (n, d) = line.split_once(' ').unwrap();
            let n: usize = n.parse().unwrap();
            let input: Vec<u8> = (0..n).map(|i| (i * 7 + 1) as u8).collect();
            assert_eq!(hex(&digest(&input)), d, "length {n}");
            seen += 1;
        }
        assert_eq!(seen, 200);
    }
}
