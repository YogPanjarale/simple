//! SHA, AES and RSA accelerators of the first ESP32. They work on registers only (no DMA), and
//! the four SHA engines share one text memory.

use crate::aes::{Block, Key};
use crate::regs::esp32::*;
use crate::sha::{sha1_block, sha256_block, H1, H256};
use crate::sys::{periods, Source, Sys};
use silicon::time::Ps;

/// Fractions of the cube roots of the first 80 primes, FIPS 180-4, 4.2.3.
#[rustfmt::skip]
const K512: [u64; 80] = [
    0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc, 0x3956c25bf348b538,
    0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118, 0xd807aa98a3030242, 0x12835b0145706fbe,
    0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2, 0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235,
    0xc19bf174cf692694, 0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
    0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5, 0x983e5152ee66dfab,
    0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4, 0xc6e00bf33da88fc2, 0xd5a79147930aa725,
    0x06ca6351e003826f, 0x142929670a0e6e70, 0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df, 0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
    0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30, 0xd192e819d6ef5218,
    0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8, 0x19a4c116b8d2d0c8, 0x1e376c085141ab53,
    0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8, 0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3, 0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
    0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b, 0xca273eceea26619c,
    0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178, 0x06f067aa72176fba, 0x0a637dc5a2c898a6,
    0x113f9804bef90dae, 0x1b710b35131c471b, 0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c, 0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
];
/// Fractions of the square roots of the first eight primes, FIPS 180-4, 5.3.5.
#[rustfmt::skip]
const H512: [u64; 8] = [
    0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
    0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
];
/// And of the next eight, 5.3.4.
#[rustfmt::skip]
const H384: [u64; 8] = [
    0xcbbb9d5dc1059ed8, 0x629a292a367cd507, 0x9159015a3070dd17, 0x152fecd8f70e5939,
    0x67332667ffc00b31, 0x8eb44a8768581511, 0xdb0c2e0d64f98fa7, 0x47b5481dbefa4fa4,
];

/// One block of SHA-384 and SHA-512, FIPS 180-4, 6.4.
fn sha512_block(h: &mut [u64; 8], text: &[u32; 32]) {
    let mut w = [0u64; 80];
    for i in 0..16 {
        w[i] = (text[2 * i] as u64) << 32 | text[2 * i + 1] as u64;
    }
    for i in 16..80 {
        let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ w[i - 15] >> 7;
        let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ w[i - 2] >> 6;
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let mut v = *h;
    for i in 0..80 {
        let s1 = v[4].rotate_right(14) ^ v[4].rotate_right(18) ^ v[4].rotate_right(41);
        let ch = v[4] & v[5] ^ !v[4] & v[6];
        let t1 = v[7]
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K512[i])
            .wrapping_add(w[i]);
        let s0 = v[0].rotate_right(28) ^ v[0].rotate_right(34) ^ v[0].rotate_right(39);
        let t2 = s0.wrapping_add(v[0] & v[1] ^ v[0] & v[2] ^ v[1] & v[2]);
        v = [
            t1.wrapping_add(t2),
            v[0],
            v[1],
            v[2],
            v[3].wrapping_add(t1),
            v[4],
            v[5],
            v[6],
        ];
    }
    for (x, y) in h.iter_mut().zip(v) {
        *x = x.wrapping_add(y);
    }
}

// Each engine has four registers from here on: start, continue, load and busy.
const SHA_ENGINES: u32 = 0x80;
const SHA_END: u32 = 0xc0;

pub struct Sha {
    text: [u32; 32],
    h1: [u32; 8],
    h256: [u32; 8],
    /// SHA-384 and SHA-512 run on the same engine.
    h512: [u64; 8],
    busy: [Ps; 4],
}

impl Sha {
    pub fn new() -> Sha {
        Sha {
            text: [0; 32],
            h1: H1,
            h256: H256,
            h512: H512,
            busy: [0; 4],
        }
    }

    pub fn reset(&mut self) {
        *self = Sha::new();
    }

    pub fn read(&self, s: &Sys, off: u32) -> u32 {
        match off {
            0..SHA_ENGINES => self.text[off as usize / 4],
            SHA_1_BUSY_REG | SHA_256_BUSY_REG | SHA_384_BUSY_REG | SHA_512_BUSY_REG => {
                (s.now < self.busy[(off - SHA_ENGINES) as usize / 16]) as u32
            }
            _ => 0,
        }
    }

    pub fn write(&mut self, s: &Sys, off: u32, v: u32) {
        if off < SHA_ENGINES {
            self.text[off as usize / 4] = v;
            return;
        }
        if v & 1 == 0 || off >= SHA_END {
            return;
        }
        let kind = (off - SHA_ENGINES) as usize / 16;
        let what = off & 15;
        if what == 0 {
            match kind {
                0 => self.h1 = H1,
                1 => self.h256 = H256,
                2 => self.h512 = H384,
                _ => self.h512 = H512,
            }
        }
        let mut bytes = [0; 64];
        for (to, word) in bytes.chunks_mut(4).zip(self.text) {
            to.copy_from_slice(&word.to_be_bytes());
        }
        // Bus clocks: one a round and a few around them.
        let clocks = match (what, kind) {
            (0 | 4, 0) => {
                sha1_block(&mut self.h1, &bytes);
                82
            }
            (0 | 4, 1) => {
                sha256_block(&mut self.h256, &bytes);
                66
            }
            (0 | 4, _) => {
                sha512_block(&mut self.h512, &self.text);
                82
            }
            // Load: the digest goes into the text memory.
            (8, 0 | 1) => {
                let (h, n) = if kind == 0 { (&self.h1, 5) } else { (&self.h256, 8) };
                self.text[..n].copy_from_slice(&h[..n]);
                8
            }
            (8, _) => {
                for (i, h) in self.h512.iter().enumerate().take(if kind == 2 { 6 } else { 8 }) {
                    self.text[2 * i] = (h >> 32) as u32;
                    self.text[2 * i + 1] = *h as u32;
                }
                8
            }
            _ => return,
        };
        self.busy[kind] = s.now + periods(clocks, s.hz.apb);
    }
}

pub struct Aes {
    /// Key from 0x10 on, text from 0x30 on.
    r: [u32; 0x20],
    busy: Ps,
}

impl Aes {
    pub fn new() -> Aes {
        Aes { r: [0; 0x20], busy: 0 }
    }

    pub fn reset(&mut self) {
        *self = Aes::new();
    }

    pub fn read(&self, s: &Sys, off: u32) -> u32 {
        match off {
            AES_IDLE_REG => (s.now >= self.busy) as u32,
            0..0x80 => self.r[off as usize / 4],
            _ => 0,
        }
    }

    pub fn write(&mut self, s: &Sys, off: u32, v: u32) {
        match off {
            AES_START_REG if v & 1 != 0 => self.run(s),
            0..0x80 => self.r[off as usize / 4] = v,
            _ => {}
        }
    }

    fn run(&mut self, s: &Sys) {
        // Bits 0 and 1: the key length; bit 2: decrypt.
        let mode = self.r[AES_MODE_REG as usize / 4] & 7;
        let decrypt = mode & 4 != 0;
        let mut key = [0; 32];
        for (to, word) in key.chunks_mut(4).zip(&self.r[4..12]) {
            to.copy_from_slice(&word.to_le_bytes());
        }
        let key = Key::new(&key[..[16, 24, 32, 32][mode as usize & 3]]);
        let mut block: Block = std::array::from_fn(|i| self.r[12 + i / 4].to_le_bytes()[i % 4]);
        match decrypt {
            true => key.decrypt(&mut block),
            false => key.encrypt(&mut block),
        }
        for (word, bytes) in self.r[12..].iter_mut().zip(block.chunks(4)) {
            *word = u32::from_le_bytes(bytes.try_into().unwrap());
        }
        // 11 to 15 clocks to encrypt, 21 or 22 to decrypt (manual).
        let clocks = if decrypt { 22 } else { 11 + 2 * (mode as u64 & 3) };
        self.busy = s.now + periods(clocks, s.hz.apb);
    }
}

// The four operands of the RSA memory, in words.
const BLOCK_WORDS: usize = 0x80;
const MODULUS: usize = 0;
/// Z: also R squared on the way in.
const RESULT: usize = 1;
const Y: usize = 2;
const X: usize = 3;
const MEMORY: u32 = 0x800;

pub struct Rsa {
    mem: [u32; 4 * BLOCK_WORDS],
    m_dash: u32,
    exp: u32,
    mult: u32,
    done: bool,
}

/// a * b / 2^(32 n) mod m, word by word as the engine does it. It uses the inverse the program
/// supplies, right or wrong.
fn montgomery(a: &[u32], b: &[u32], m: &[u32], dash: u32) -> Vec<u32> {
    let n = m.len();
    let mut t = vec![0u32; n + 2];
    let row = |t: &mut Vec<u32>, x: u32, v: &[u32]| {
        let mut c = 0u64;
        for i in 0..n {
            let s = x as u64 * v[i] as u64 + t[i] as u64 + c;
            t[i] = s as u32;
            c = s >> 32;
        }
        let s = t[n] as u64 + c;
        t[n] = s as u32;
        t[n + 1] += (s >> 32) as u32;
    };
    for x in a {
        row(&mut t, *x, b);
        let u = t[0].wrapping_mul(dash);
        row(&mut t, u, m);
        t.remove(0);
        t.push(0);
    }
    if t[n] != 0 || t[..n].iter().rev().cmp(m.iter().rev()).is_ge() {
        let mut borrow = 0i64;
        for i in 0..n {
            let d = t[i] as i64 - m[i] as i64 - borrow;
            t[i] = d as u32;
            borrow = (d < 0) as i64;
        }
    }
    t.truncate(n);
    t
}

impl Rsa {
    pub fn new() -> Rsa {
        Rsa {
            mem: [0; 4 * BLOCK_WORDS],
            m_dash: 0,
            exp: 0,
            mult: 0,
            done: false,
        }
    }

    pub fn reset(&mut self, s: &mut Sys) {
        *self = Rsa::new();
        s.cancel(Source::Rsa);
        s.set_irq(ETS_RSA_INTR_SOURCE, false);
    }

    fn operand(&self, which: usize, n: usize) -> &[u32] {
        &self.mem[BLOCK_WORDS * which..][..n]
    }

    fn finish(&mut self, s: &mut Sys, z: &[u32], products: u64) {
        self.mem[BLOCK_WORDS * RESULT..][..z.len()].copy_from_slice(z);
        let n = z.len() as u64;
        // Taken from the ESP32-C3's engine, which is the closest one measured.
        let time = periods(products * (43 * n * n / 10 + 20), s.hz.apb);
        s.after(Source::Rsa, time);
    }

    /// X to the power of Y modulo M.
    fn power(&mut self, s: &mut Sys) {
        let n = 16 * (self.exp as usize & 7) + 16;
        let [m, y, x, r2] = [MODULUS, Y, X, RESULT].map(|which| self.operand(which, n));
        let mut one = vec![0u32; n];
        one[0] = 1;
        let dash = self.m_dash;
        let base = montgomery(x, r2, m, dash);
        let mut z = montgomery(&one, r2, m, dash);
        let bit = |i: usize| y[i / 32] >> (i % 32) & 1 != 0;
        let top = (0..32 * n).rev().find(|&i| bit(i));
        let mut products = 3;
        for i in (0..top.map_or(0, |t| t + 1)).rev() {
            z = montgomery(&z, &z, m, dash);
            products += 1;
            if bit(i) {
                z = montgomery(&z, &base, m, dash);
                products += 1;
            }
        }
        z = montgomery(&z, &one, m, dash);
        self.finish(s, &z, products);
    }

    fn multiply(&mut self, s: &mut Sys) {
        let n = 16 * (self.mult as usize & 7) + 16;
        if self.mult & 8 == 0 {
            // One Montgomery step on what Z holds; programs run two.
            let [x, z, m] = [X, RESULT, MODULUS].map(|which| self.operand(which, n));
            let z = montgomery(x, z, m, self.m_dash);
            return self.finish(s, &z, 1);
        }
        // Factors of half the size: X, and Y in the upper half of Z.
        let half = n / 2;
        let y = &self.operand(RESULT, n)[half..];
        let product = crate::rsa::multiply(self.operand(X, half), y);
        self.finish(s, &product, 1);
    }

    pub fn fire(&mut self, s: &mut Sys) {
        self.done = true;
        s.set_irq(ETS_RSA_INTR_SOURCE, true);
    }

    pub fn read(&self, off: u32) -> u32 {
        match off {
            0..MEMORY => self.mem[off as usize / 4],
            RSA_M_DASH_REG => self.m_dash,
            RSA_MODEXP_MODE_REG => self.exp,
            RSA_MULT_MODE_REG => self.mult,
            RSA_CLEAR_INTERRUPT_REG => self.done as u32,
            // Its memory has been cleared after the reset.
            RSA_QUERY_CLEAN_REG => 1,
            _ => 0,
        }
    }

    pub fn write(&mut self, s: &mut Sys, off: u32, v: u32) {
        match off {
            0..MEMORY => self.mem[off as usize / 4] = v,
            RSA_M_DASH_REG => self.m_dash = v,
            RSA_MODEXP_MODE_REG => self.exp = v,
            RSA_MULT_MODE_REG => self.mult = v,
            RSA_MODEXP_START_REG if v & 1 != 0 => self.power(s),
            RSA_MULT_START_REG if v & 1 != 0 => self.multiply(s),
            RSA_CLEAR_INTERRUPT_REG if v & 1 != 0 => {
                self.done = false;
                s.set_irq(ETS_RSA_INTR_SOURCE, false);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reg::Table;
    use crate::sys::Model;

    fn sys() -> Sys {
        let mut s = Sys::new(Model::C3);
        s.table = Table::esp32();
        s
    }

    /// Lets the time pass until a busy register reads `done`, as a driver polls it.
    fn poll(s: &mut Sys, mut read: impl FnMut(&Sys) -> u32, done: u32) {
        assert_ne!(read(s), done, "busy at first");
        s.now += 10_000_000;
        assert_eq!(read(s), done);
    }

    /// The sequence of ESP-IDF's `sha_hal`: text, start, continue, load, read.
    fn digest(engine: u32, blocks: &[[u32; 32]], words: usize) -> Vec<u32> {
        let mut s = sys();
        let mut sha = Sha::new();
        let base = SHA_ENGINES + 16 * engine;
        for (index, block) in blocks.iter().enumerate() {
            let length = if engine < 2 { 16 } else { 32 };
            for (i, word) in block[..length].iter().enumerate() {
                sha.write(&s, 4 * i as u32, *word);
            }
            sha.write(&s, base + if index == 0 { 0 } else { 4 }, 1);
            poll(&mut s, |s| sha.read(s, base + 12), 0);
        }
        sha.write(&s, base + 8, 1);
        poll(&mut s, |s| sha.read(s, base + 12), 0);
        (0..words).map(|i| sha.read(&s, 4 * i as u32)).collect()
    }

    /// The padded message of FIPS 180, in blocks of `words` words.
    fn padded(message: &[u8], words: usize) -> Vec<[u32; 32]> {
        let mut m = message.to_vec();
        m.push(0x80);
        // The length takes 8 bytes, or 16 with blocks of 1024 bits.
        while m.len() % (4 * words) != 4 * words - words / 2 {
            m.push(0);
        }
        m.extend(&(message.len() as u128 * 8).to_be_bytes()[16 - words / 2..]);
        m.chunks(4 * words)
            .map(|block| {
                let mut out = [0; 32];
                for (word, bytes) in out.iter_mut().zip(block.chunks(4)) {
                    *word = u32::from_be_bytes(bytes.try_into().unwrap());
                }
                out
            })
            .collect()
    }

    fn hex(words: &[u32]) -> String {
        words.iter().map(|w| format!("{w:08x}")).collect()
    }

    #[test]
    fn sha_examples_of_fips_180() {
        let abc = |words| padded(b"abc", words);
        assert_eq!(hex(&digest(0, &abc(16), 5)), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            hex(&digest(1, &abc(16), 8)),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&digest(2, &abc(32), 12)),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        );
        assert_eq!(
            hex(&digest(3, &abc(32), 16)),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
        // Two blocks: the second one continues.
        let long = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(
            hex(&digest(1, &padded(long, 16), 8)),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    /// Words as the registers hold bytes: the first byte lowest.
    fn little(bytes: &[u8]) -> Vec<u32> {
        bytes
            .chunks(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn aes_examples_of_fips_197() {
        // Appendix C: one plain text, three keys.
        let plain: Vec<u8> = (0..16).map(|i| i * 0x11).collect();
        let key: Vec<u8> = (0..32).collect();
        let ciphers = [
            (0u32, 0x69c4e0d86a7b0430d8cdb78070b4c55au128),
            (1, 0xdda97ca4864cdfe06eaf70a0ec0d7191),
            (2, 0x8ea2b7ca516745bfeafc49904b496089),
        ];
        for (mode, cipher) in ciphers {
            let mut s = sys();
            let mut aes = Aes::new();
            for (mode, from, to) in [
                (mode, plain.clone(), cipher.to_be_bytes().to_vec()),
                (mode + 4, cipher.to_be_bytes().to_vec(), plain.clone()),
            ] {
                // `aes_ll`: mode, key, text, start, wait for idle.
                aes.write(&s, AES_MODE_REG, mode);
                for (i, word) in little(&key[..16 + 8 * (mode as usize & 3)]).iter().enumerate() {
                    aes.write(&s, 0x10 + 4 * i as u32, *word);
                }
                for (i, word) in little(&from).iter().enumerate() {
                    aes.write(&s, 0x30 + 4 * i as u32, *word);
                }
                aes.write(&s, AES_START_REG, 1);
                poll(&mut s, |s| aes.read(s, AES_IDLE_REG), 1);
                let out: Vec<u32> = (0..4).map(|i| aes.read(&s, 0x30 + 4 * i)).collect();
                assert_eq!(out, little(&to), "mode {mode}");
            }
        }
    }

    /// -m^-1 mod 2^32, as `mbedtls_mpi_montg_init` finds it.
    fn inverse(m: u32) -> u32 {
        (0..5)
            .fold(1u32, |x, _| x.wrapping_mul(2u32.wrapping_sub(m.wrapping_mul(x))))
            .wrapping_neg()
    }

    fn load(s: &mut Sys, rsa: &mut Rsa, which: usize, value: u32) {
        rsa.write(s, (4 * BLOCK_WORDS * which) as u32, value);
    }

    /// Runs to the interrupt and returns the lowest words of the result.
    fn finish(s: &mut Sys, rsa: &mut Rsa) -> (u32, u32) {
        assert_eq!(rsa.read(RSA_CLEAR_INTERRUPT_REG), 0);
        let (source, at) = s.due(u64::MAX - 1).expect("a result");
        assert_eq!(source, Source::Rsa);
        s.now = at;
        rsa.fire(s);
        assert_eq!(rsa.read(RSA_CLEAR_INTERRUPT_REG), 1);
        assert_ne!(s.irq & 1 << ETS_RSA_INTR_SOURCE, 0);
        rsa.write(s, RSA_CLEAR_INTERRUPT_REG, 1);
        assert_eq!(s.irq, 0);
        let at = (4 * BLOCK_WORDS * RESULT) as u32;
        (rsa.read(at), rsa.read(at + 4))
    }

    #[test]
    fn rsa_textbook_example() {
        // p = 61, q = 53, n = 3233, e = 17, d = 2753: 65 encrypts to 2790.
        let n = 3233;
        // R squared mod n, with R = 2^512.
        let r2 = (0..1024).fold(1, |x, _| 2 * x % n);
        let mut s = sys();
        let mut rsa = Rsa::new();
        assert_eq!(rsa.read(RSA_QUERY_CLEAN_REG), 1);
        for (from, exponent, to) in [(65, 17, 2790), (2790, 2753, 65)] {
            // `mpi_ll` for a power: M, X, Y, R squared, M', mode, start.
            load(&mut s, &mut rsa, MODULUS, n);
            load(&mut s, &mut rsa, X, from);
            load(&mut s, &mut rsa, Y, exponent);
            load(&mut s, &mut rsa, RESULT, r2);
            rsa.write(&mut s, RSA_M_DASH_REG, inverse(n));
            rsa.write(&mut s, RSA_MODEXP_MODE_REG, 0);
            rsa.write(&mut s, RSA_MODEXP_START_REG, 1);
            assert_eq!(finish(&mut s, &mut rsa), (to, 0));
        }
        // A product modulo n in two steps: with R squared first, then with Y in place of X.
        load(&mut s, &mut rsa, RESULT, r2);
        load(&mut s, &mut rsa, X, 1234);
        rsa.write(&mut s, RSA_MULT_MODE_REG, 0);
        rsa.write(&mut s, RSA_MULT_START_REG, 1);
        finish(&mut s, &mut rsa);
        load(&mut s, &mut rsa, X, 2345);
        rsa.write(&mut s, RSA_MULT_START_REG, 1);
        assert_eq!(finish(&mut s, &mut rsa), (1234 * 2345 % n, 0));
        // A plain product of two 256-bit factors: Y stands in the upper half of Z.
        load(&mut s, &mut rsa, X, u32::MAX);
        rsa.write(&mut s, (4 * (BLOCK_WORDS * RESULT + 8)) as u32, u32::MAX);
        rsa.write(&mut s, RSA_MULT_MODE_REG, 8);
        rsa.write(&mut s, RSA_MULT_START_REG, 1);
        assert_eq!(finish(&mut s, &mut rsa), (1, 0xffff_fffe));
    }
}
