//! The cryptographic engines through their registers, with published test vectors.

mod common;

use common::bench::{hex, Bench, MODELS};
use esp::Model;
use silicon::chip::Chip;
use silicon::time::{MS, US};

// Triggers of the DMA controller
const DMA_AES: u32 = 6;
const DMA_SHA: u32 = 7;

/// Interrupt sources: AES, SHA and RSA.
fn sources(model: Model) -> [u32; 3] {
    match model {
        Model::C3 => [48, 49, 47],
        Model::C6 => [73, 74, 75],
        Model::S3 | Model::Esp32 => unreachable!("these tests are for the RISC-V chips"),
    }
}

// SHA

/// Pads a message as FIPS 180-2 asks for.
fn padded(message: &[u8]) -> Vec<u8> {
    let mut all = message.to_vec();
    all.push(0x80);
    all.resize((all.len() + 8).next_multiple_of(64) - 8, 0);
    all.extend((message.len() as u64 * 8).to_be_bytes());
    all
}

/// FIPS 180-2, appendices A and B, and the change notice for SHA-224: one block, two blocks.
#[test]
fn sha_by_dma() {
    let two = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    for model in MODELS {
        for (mode, message, digest) in [
            (0, &b"abc"[..], "a9993e364706816aba3e25717850c26c9cd0d89d"),
            (0, two, "84983e441c3bd26ebaae4aa1f95129e5e54670f1"),
            (1, b"abc", "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7"),
            (1, two, "75388b16512776cc5dba5da1fd890150b0c6455cb4f58b1952522525"),
            (
                2,
                b"abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                2,
                two,
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
        ] {
            let mut bench = Bench::new(model);
            let sha = bench.sha;
            let data = padded(message);
            bench.send(1, DMA_SHA, &data, &[10, data.len() - 10]);
            bench.put(sha, mode);
            bench.put(sha + 0x28, 1);
            bench.put(sha + 0xc, data.len() as u32 / 64);
            bench.put(sha + 0x1c, 1);
            assert_eq!(bench.get(sha + 0x18), 1, "busy");
            assert!(!bench.interrupt(sources(model)[1]));
            bench.pass(10 * US);
            assert_eq!(bench.get(sha + 0x18), 0);
            assert!(bench.interrupt(sources(model)[1]));
            bench.put(sha + 0x24, 1);
            assert!(!bench.interrupt(sources(model)[1]));
            let digest = hex(digest);
            assert_eq!(
                bench.get_bytes(sha + 0x40, digest.len() as u32),
                digest,
                "{model:?} {mode}"
            );
        }
    }
}

/// FIPS 180-2, B.3: a million times the letter a, in jobs that go on from one another. The list
/// comes after the start here.
#[test]
fn a_long_message_goes_on_from_job_to_job() {
    let mut bench = Bench::new(Model::C3);
    let sha = bench.sha;
    let data = padded(&[b'a'; 1_000_000]);
    bench.put(sha, 2);
    for (job, part) in data.chunks(63 * 64).enumerate() {
        bench.put(sha + 0xc, part.len() as u32 / 64);
        bench.put(sha + if job == 0 { 0x1c } else { 0x20 }, 1);
        bench.pass(US);
        assert_eq!(bench.get(sha + 0x18), 1, "it waits for data");
        bench.send(0, DMA_SHA, part, &[part.len()]);
        bench.pass(200 * US);
        assert_eq!(bench.get(sha + 0x18), 0);
    }
    assert_eq!(
        bench.get_bytes(sha + 0x40, 32),
        hex("cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0")
    );
}

// AES

/// FIPS 197, C.1 and C.3.
#[test]
fn aes_blocks() {
    let key: Vec<u8> = (0..32).collect();
    let plain = hex("00112233445566778899aabbccddeeff");
    for model in MODELS {
        for (mode, length, secret) in [
            (0, 16, "69c4e0d86a7b0430d8cdb78070b4c55a"),
            (2, 32, "8ea2b7ca516745bfeafc49904b496089"),
        ] {
            let secret = hex(secret);
            let mut bench = Bench::new(model);
            let aes = bench.aes;
            bench.put_bytes(aes, &key[..length]);
            for (mode, from, to) in [(mode, &plain, &secret), (mode + 4, &secret, &plain)] {
                bench.put(aes + 0x40, mode);
                bench.put_bytes(aes + 0x20, from);
                bench.put(aes + 0x48, 1);
                assert_eq!(bench.get(aes + 0x4c), 1, "busy");
                bench.pass(2 * US);
                assert_eq!(bench.get(aes + 0x4c), 0);
                assert_eq!(&bench.get_bytes(aes + 0x30, 16), to, "{model:?} {mode}");
            }
        }
    }
}

const KEY_128: &str = "2b7e151628aed2a6abf7158809cf4f3c";
const KEY_256: &str = "603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4";
const PLAIN: &str = "6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51\
                     30c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710";
const VECTOR: &str = "000102030405060708090a0b0c0d0e0f";
const COUNTER: &str = "f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff";

const ECB: u32 = 0;
const CBC: u32 = 1;
const OFB: u32 = 2;
const CTR: u32 = 3;
const CFB8: u32 = 4;
const CFB128: u32 = 5;

/// NIST SP 800-38A, appendix F. It gives 18 bytes for CFB8; the rest of those is from OpenSSL.
#[rustfmt::skip]
const CHAINED: &[(u32, &str, &str)] = &[
    (ECB, KEY_128, "3ad77bb40d7a3660a89ecaf32466ef97f5d3d58503b9699de785895a96fdbaaf \
             43b1cd7f598ece23881b00e3ed0306887b0c785e27e8ad3f8223207104725dd4"),
    (CBC, KEY_128, "7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b2 \
             73bed6b8e3c1743b7116e69e222295163ff1caa1681fac09120eca307586e1a7"),
    (OFB, KEY_128, "3b3fd92eb72dad20333449f8e83cfb4a7789508d16918f03f53c52dac54ed825 \
             9740051e9c5fecf64344f7a82260edcc304c6528f659c77866a510d9c1d6ae5e"),
    (CTR, KEY_128, "874d6191b620e3261bef6864990db6ce9806f66b7970fdff8617187bb9fffdff \
             5ae4df3edbd5d35e5b4f09020db03eab1e031dda2fbe03d1792170a0f3009cee"),
    (CFB8, KEY_128, "3b79424c9c0dd436bace9e0ed4586a4f32b9ded50ae3ba69d472e88267fb5052 \
             70cbad1e257691f7c47c5038297edda32ff26d0ed19174096161ecc14086dd62"),
    (CFB128, KEY_128, "3b3fd92eb72dad20333449f8e83cfb4ac8a64537a0b3a93fcde3cdad9f1ce58b \
             26751f67a3cbb140b1808cf187a4f4dfc04b05357c5d1c0eeac4c66f9ff7f2e6"),
    (ECB, KEY_256, "f3eed1bdb5d2a03c064b5a7e3db181f8591ccb10d410ed26dc5ba74a31362870 \
             b6ed21b99ca6f4f9f153e7b1beafed1d23304b7a39f9f3ff067d8d8f9e24ecc7"),
    (CBC, KEY_256, "f58c4c04d6e5f1ba779eabfb5f7bfbd69cfc4e967edb808d679f777bc6702c7d \
             39f23369a9d9bacfa530e26304231461b2eb05e2c39be9fcda6c19078c6a9d1b"),
    (OFB, KEY_256, "dc7e84bfda79164b7ecd8486985d38604febdc6740d20b3ac88f6ad82a4fb08d \
             71ab47a086e86eedf39d1c5bba97c4080126141d67f37be8538f5a8be740e484"),
    (CTR, KEY_256, "601ec313775789a5b7a7f504bbf3d228f443e3ca4d62b59aca84e990cacaf5c5 \
             2b0930daa23de94ce87017ba2d84988ddfc9c58db67aada613c2dd08457941a6"),
    (CFB8, KEY_256, "dc1f1a8520a64db55fcc8ac554844e889700adc6e10c63cf2d8cd2d8ce668f3e \
             b9191719c47444fb43bff9b9883c2cd051120402009f974998c89d195722a75b"),
    (CFB128, KEY_256, "dc7e84bfda79164b7ecd8486985d386039ffed143b28b1c832113c6331e5407b \
             df10132415e54b92a13ed0a8267ae2f975a385741ab9cef82031623d55b1e471"),
];

/// Runs a job by DMA and gives what comes out and the vector after it.
fn aes_job(bench: &mut Bench, mode: u32, key: &str, decrypt: bool, vector: &str, data: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let (aes, key) = (bench.aes, hex(key));
    let blocks = data.len() as u32 / 16;
    bench.put_bytes(aes, &key);
    bench.put(aes + 0x40, (key.len() == 32) as u32 * 2 + decrypt as u32 * 4);
    bench.put(aes + 0x90, 1);
    bench.put(aes + 0x94, mode);
    bench.put(aes + 0x98, blocks);
    bench.put(aes + 0xb0, 1);
    bench.put_bytes(aes + 0x50, &hex(vector));
    let (list, buffer) = bench.receive(1, DMA_AES, &[20, 100]);
    bench.send(0, DMA_AES, data, &[5, data.len() - 5]);
    bench.put(aes + 0x48, 1);
    assert_eq!(bench.get(aes + 0x4c), 1, "busy");
    bench.pass(100 * US);
    assert_eq!(bench.get(aes + 0x4c), 2, "done");
    let source = sources(bench.model)[0];
    assert!(bench.interrupt(source));
    bench.put(aes + 0xac, 1);
    assert!(!bench.interrupt(source));
    bench.put(aes + 0xb8, 1);
    assert_eq!(bench.get(aes + 0x4c), 0, "idle");
    // The end of the job closes the last descriptor, and only that one.
    assert_eq!(bench.get(list), 20 | 20 << 12);
    assert_eq!(bench.get(list + 12) >> 12 & 0xfff, data.len() as u32 - 20);
    assert_ne!(bench.get(list + 12) & common::bench::LAST, 0);
    (
        bench.get_bytes(buffer, data.len() as u32),
        bench.get_bytes(aes + 0x50, 16),
    )
}

#[test]
fn aes_block_modes_by_dma() {
    let plain = hex(PLAIN);
    for model in MODELS {
        for &(mode, key, secret) in CHAINED {
            let secret = hex(secret);
            let vector = if mode == CTR { COUNTER } else { VECTOR };
            let mut bench = Bench::new(model);
            let (out, after) = aes_job(&mut bench, mode, key, false, vector, &plain);
            assert_eq!(out, secret, "mode {mode}, {key}");
            let (out, after_back) = aes_job(&mut bench, mode, key, true, vector, &secret);
            assert_eq!(out, plain, "mode {mode}, {key}, back");
            // The vector is left as the next job needs it.
            let last = &secret[48..];
            let xor: Vec<u8> = last.iter().zip(&plain[48..]).map(|(a, b)| a ^ b).collect();
            let expected = match mode {
                ECB => hex(vector),
                CBC | CFB8 | CFB128 => last.to_vec(),
                OFB => xor,
                _ => hex("f0f1f2f3f4f5f6f7f8f9fafbfcfdff03"),
            };
            assert_eq!((&after, &after_back), (&expected, &expected), "mode {mode}");
            assert!(bench.drain_findings().is_empty());
        }
    }
}

/// 32 or all 128 bits of the vector count.
#[test]
fn the_width_of_the_aes_counter_is_a_setting() {
    // The stream after the first block is the cipher of the vector counted up, from OpenSSL.
    for (wide, second, after) in [
        (
            0,
            "7df76b0c1ab899b33e42f047b91b546f",
            "00000000000000000000000000000001",
        ),
        (
            1,
            "6791ab9e2faeedef478d0e7c254011ae",
            "00000000000000000000000100000001",
        ),
    ] {
        let mut bench = Bench::new(Model::C3);
        bench.put(bench.aes + 0x9c, wide);
        let (out, vector) = aes_job(
            &mut bench,
            CTR,
            KEY_128,
            false,
            "000000000000000000000000ffffffff",
            &[0; 32],
        );
        assert_eq!((&out[16..], vector), (&hex(second)[..], hex(after)));
    }
}

// RSA

/// The 2048-bit prime p of RFC 3526, group 14. (p - 1) / 2 is prime too.
const PRIME: &str = "ffffffffffffffffc90fdaa22168c234c4c6628b80dc1cd129024e088a67cc74020bbea63b139b22514a08798e3404dd \
     ef9519b3cd3a431b302b0a6df25f14374fe1356d6d51c245e485b576625e7ec6f44c42e9a637ed6b0bff5cb6f406b7ed \
     ee386bfb5a899fa5ae9f24117c4b1fe649286651ece45b3dc2007cb8a163bf0598da48361c55d39a69163fa8fd24cf5f \
     83655d23dca3ad961c62f356208552bb9ed529077096966d670c354e4abc9804f1746c08ca18217c32905e462e36ce3b \
     e39e772c180e86039b2783a2ec07a28fb5c55df06f4c52c9de2bcbf6955817183995497cea956ae515d2261898fa0510 \
     15728e5a8aacaa68ffffffffffffffff";

const LENGTH: u32 = 0x804;
const POWER: u32 = 0x80c;
const MULTIPLY_MODULO: u32 = 0x810;
const MULTIPLY: u32 = 0x814;
const RESULT: u32 = 0x200;
const Y: u32 = 0x400;
const X: u32 = 0x600;

/// The bytes of a number of 2048 bits, the lowest first.
fn number(digits: &str) -> Vec<u8> {
    let mut bytes = hex(digits);
    bytes.reverse();
    bytes.resize(256, 0);
    bytes
}

fn small(value: u32) -> Vec<u8> {
    number(&format!("{value:08x}"))
}

/// Starts the engine, waits for it and gives the time it took.
fn rsa_run(bench: &mut Bench, command: u32) -> u64 {
    let (rsa, source) = (bench.rsa, sources(bench.model)[2]);
    bench.put(rsa + command, 1);
    let start = bench.time();
    assert_eq!(bench.get(rsa + 0x818), 0, "at work");
    while bench.get(rsa + 0x818) == 0 {
        assert!(!bench.interrupt(source));
        bench.pass(10 * US);
    }
    let time = bench.time() - start;
    bench.pass(US);
    assert!(bench.interrupt(source));
    bench.put(rsa + 0x81c, 1);
    assert!(!bench.interrupt(source));
    time
}

#[test]
fn rsa_powers() {
    let prime = number(PRIME);
    let (mut less, mut half) = (prime.clone(), prime.clone());
    less[0] -= 1;
    // (p - 1) / 2: p shifted down by one bit.
    for index in 0..256 {
        half[index] = prime[index] >> 1 | prime.get(index + 1).map_or(0, |next| next << 7);
    }
    for model in MODELS {
        let mut bench = Bench::new(model);
        let rsa = bench.rsa;
        bench.put(rsa + LENGTH, 63);
        bench.put_bytes(rsa, &prime);
        let mut power = |base: &[u8], exponent: &[u8]| {
            bench.put_bytes(rsa + X, base);
            bench.put_bytes(rsa + Y, exponent);
            rsa_run(&mut bench, POWER);
            bench.get_bytes(rsa + RESULT, 256)
        };
        assert_eq!(power(&small(2), &small(10)), small(1024));
        assert_eq!(power(&small(7), &small(0)), small(1));
        // Fermat, and Euler: 2 is a square modulo p, p - 1 is not.
        assert_eq!(power(&small(3), &less), small(1));
        assert_eq!(power(&small(2), &half), small(1));
        assert_eq!(power(&less, &half), less);
        // Python's pow gives the same.
        let result = power(&small(3), &small(65537));
        let mut ends = result[248..].to_vec();
        ends.extend(&result[..8]);
        assert_eq!(
            ends,
            [
                number("7c6bd4cc65f14cf0")[..8].to_vec(),
                number("9ece7b46bf4770fa")[..8].to_vec()
            ]
            .concat()
        );
    }
}

/// Without constant time the public exponent 65537 takes 17 squares and 2 products, if the
/// engine is told where the top bit is.
#[test]
fn rsa_options_change_the_time() {
    let mut bench = Bench::new(Model::C3);
    let rsa = bench.rsa;
    bench.put(rsa + LENGTH, 63);
    bench.put_bytes(rsa, &number(PRIME));
    bench.put_bytes(rsa + X, &small(3));
    bench.put_bytes(rsa + Y, &small(65537));
    let constant = rsa_run(&mut bench, POWER);
    bench.put(rsa + 0x820, 0);
    let walked = rsa_run(&mut bench, POWER);
    bench.put(rsa + 0x824, 1);
    bench.put(rsa + 0x828, 16);
    let searched = rsa_run(&mut bench, POWER);
    let ratio = |a: u64, b: u64| a as f64 / b as f64;
    assert!((ratio(constant, walked) - 4096.0 / 2050.0).abs() < 0.01);
    assert!((ratio(constant, searched) - 4096.0 / 19.0).abs() < 4.0, "{searched}");
    assert_eq!(
        bench.get(rsa + RESULT) as u64,
        u64::from_str_radix("9ece7b46bf4770fa", 16).unwrap() & 0xffff_ffff
    );
}

#[test]
fn rsa_products() {
    let prime = number(PRIME);
    let mut less = prime.clone();
    less[0] -= 1;
    for model in MODELS {
        let mut bench = Bench::new(model);
        let rsa = bench.rsa;
        bench.put(rsa + LENGTH, 63);
        bench.put_bytes(rsa, &prime);
        // (-1) * (-1) and (-1) * 5.
        bench.put_bytes(rsa + X, &less);
        bench.put_bytes(rsa + Y, &less);
        rsa_run(&mut bench, MULTIPLY_MODULO);
        assert_eq!(bench.get_bytes(rsa + RESULT, 256), small(1));
        bench.put_bytes(rsa + Y, &small(5));
        rsa_run(&mut bench, MULTIPLY_MODULO);
        let mut expected = prime.clone();
        expected[0] -= 5;
        assert_eq!(bench.get_bytes(rsa + RESULT, 256), expected);

        // 1024 bits by 1024 bits: (2^1024 - 1)^2 = 2^2048 - 2^1025 + 1. The second operand
        // stands above the first half of the result.
        bench.put_bytes(rsa + X, &[0xff; 128]);
        bench.put_bytes(rsa + RESULT, &[0; 128]);
        bench.put_bytes(rsa + RESULT + 128, &[0xff; 128]);
        rsa_run(&mut bench, MULTIPLY);
        let mut square = vec![0; 256];
        square[0] = 1;
        square[128] = 0xfe;
        square[129..].fill(0xff);
        assert_eq!(bench.get_bytes(rsa + RESULT, 256), square);
    }
}

#[test]
fn rsa_interrupts_can_be_masked() {
    let mut bench = Bench::new(Model::C6);
    let rsa = bench.rsa;
    bench.put(rsa + 0x82c, 0);
    bench.put(rsa, 7);
    bench.put(rsa + MULTIPLY_MODULO, 1);
    bench.pass(MS);
    assert!(!bench.interrupt(75));
    bench.put(rsa + 0x82c, 1);
    assert!(bench.interrupt(75));
}

// HMAC

const FOR_SOFTWARE: u32 = 8;

/// Burns a key with its purpose into one of the six key blocks.
fn burn_key(bench: &mut Bench, slot: u32, key: &[u8], purpose: u32) {
    let efuse = bench.efuse;
    let mut burn = |block: u32, words: [u32; 8]| {
        for (index, word) in words.into_iter().enumerate() {
            bench.put(efuse + 4 * index as u32, word);
        }
        bench.put(efuse + 0x1cc, 0x5a5a);
        bench.put(efuse + 0x1d4, 2 | block << 2);
    };
    let mut whole = [0; 32];
    whole[..key.len()].copy_from_slice(key);
    burn(
        4 + slot,
        std::array::from_fn(|index| u32::from_le_bytes(whole[4 * index..][..4].try_into().unwrap())),
    );
    // Purposes 0 and 1 are at the top of word 2, the others follow in word 3.
    let mut fuses = [0; 8];
    match slot {
        0..=1 => fuses[2] = purpose << (24 + 4 * slot),
        _ => fuses[3] = purpose << (4 * (slot - 2)),
    }
    burn(0, fuses);
}

/// HMAC as ESP-IDF's `esp_hmac_calculate` runs it. `by_hardware`: the engine pads.
fn hmac(bench: &mut Bench, slot: u32, message: &[u8], by_hardware: bool) -> Vec<u8> {
    let hmac = bench.hmac;
    bench.put(hmac + 0x40, 1);
    bench.put(hmac + 0x44, FOR_SOFTWARE);
    bench.put(hmac + 0x48, slot);
    bench.put(hmac + 0x4c, 1);
    assert_eq!(bench.get(hmac + 0x68), 0, "the key is for this");
    let mut blocks = message.to_vec();
    if !by_hardware {
        blocks = padded(message);
        let end = blocks.len() - 8;
        blocks[end..].copy_from_slice(&(message.len() as u64 * 8 + 512).to_be_bytes());
    }
    let count = blocks.len() / 64;
    for (index, block) in blocks.chunks(64).enumerate() {
        let last = index + 1 == count;
        if last && index > 0 && !by_hardware {
            bench.put(hmac + 0xf0, 1);
        } else if index > 0 {
            bench.put(hmac + 0x54, 1);
        }
        bench.put_bytes(hmac + 0x80, block);
        bench.put(hmac + if count == 1 && !by_hardware { 0xf4 } else { 0x50 }, 1);
    }
    if by_hardware {
        bench.put(hmac + 0x58, 1);
    }
    let result = bench.get_bytes(hmac + 0xc0, 32);
    bench.put(hmac + 0x5c, 1);
    assert_eq!(bench.get_bytes(hmac + 0xc0, 32), [0; 32], "software is done with it");
    result
}

/// RFC 4231, cases 1, 2 and 3. The hardware fills a short key up with zeros, as HMAC does.
#[test]
fn hmac_of_short_messages() {
    for model in MODELS {
        for (slot, key, message, digest) in [
            (
                0,
                &[0x0b; 20][..],
                &b"Hi There"[..],
                "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7",
            ),
            (
                3,
                b"Jefe",
                b"what do ya want for nothing?",
                "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
            ),
            (
                5,
                &[0xaa; 20],
                &[0xdd; 50],
                "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe",
            ),
        ] {
            let mut bench = Bench::new(model);
            burn_key(&mut bench, slot, key, FOR_SOFTWARE);
            assert_eq!(hmac(&mut bench, slot, message, false), hex(digest), "{model:?} {slot}");
        }
    }
}

/// Longer messages, padded by software or by the engine. The digests are from Python's hmac.
#[test]
fn hmac_of_long_messages() {
    let mut bench = Bench::new(Model::C3);
    burn_key(&mut bench, 1, &[0x0b; 20], FOR_SOFTWARE);
    let message: Vec<u8> = (0..128).collect();
    for (length, digest) in [
        (64, "d2c51f25da6389fe132abcacc9eabc62e6072588b04a18a4bf0cc8cf0353134c"),
        (100, "913340fbb224345794430c3cfc7ea9d3887f57f717d39e86c85c4acd3e3e05c3"),
        (120, "1551db7f7bdce7b122008a44fff68c7c38e475f0357506f395ccbbad59553b9b"),
        (128, "eb9092b4ac2b14c8888da45fc9a7865353142735157401c7f0439739cad81324"),
    ] {
        assert_eq!(hmac(&mut bench, 1, &message[..length], false), hex(digest), "{length}");
        if length % 64 == 0 {
            assert_eq!(hmac(&mut bench, 1, &message[..length], true), hex(digest), "{length}");
        }
    }
}

#[test]
fn a_key_serves_its_purpose_only() {
    const FOR_HARDWARE: u32 = 5;
    for (purpose, asked, wrong) in [
        (8, 8, 0),
        (8, 7, 1),
        (7, 8, 1),
        (FOR_HARDWARE, 6, 0),
        (FOR_HARDWARE, 8, 1),
    ] {
        let mut bench = Bench::new(Model::C6);
        burn_key(&mut bench, 0, &[1; 32], purpose);
        let hmac = bench.hmac;
        for (register, value) in [(0x40, 1), (0x44, asked), (0x48, 0), (0x4c, 1)] {
            bench.put(hmac + register, value);
        }
        assert_eq!(bench.get(hmac + 0x68), wrong, "{purpose} {asked}");
        bench.put(hmac + 0xf4, 1);
        let shown = bench.get_bytes(hmac + 0xc0, 32) != [0; 32];
        assert_eq!(shown, asked == FOR_SOFTWARE && wrong == 0);
    }
}
