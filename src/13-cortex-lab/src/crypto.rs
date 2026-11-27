//! Crypto on the micro:bit: what the authenticator's HMAC-SHA256 costs, and
//! AES in software vs. the nRF52's AES peripheral.
//!
//! The Cortex-M4 has no crypto instructions. SHA-256 runs in software, held
//! up by the barrel shifter (`eor r4, r4, r12, ror #11`: rotate and XOR in
//! one 1-cycle instruction). AES can run in software, or on Nordic's **ECB**
//! peripheral: a small AES-128 encryption engine next to the CPU.

use core::hint::black_box;
use core::sync::atomic::{compiler_fence, Ordering};

use aes::cipher::BlockEncrypt;
use hmac::{Hmac, Mac};
use sha2::digest::generic_array::GenericArray;
use sha2::Sha256;

/// HMAC-SHA256(key, nonce), exactly as `authenticate::crypto::sign` does it.
#[inline(never)]
pub fn hmac_sign(key: &[u8; 32], nonce: &[u8; 32]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("any key size");
    mac.update(nonce);
    mac.finalize().into_bytes().into()
}

/// One SHA-256 compression: mixes one 64-byte block into the 8-word state.
/// Everything SHA-256 does is built from this.
#[inline(never)]
pub fn sha256_block(state: &mut [u32; 8], block: &[u8; 64]) {
    sha2::compress256(state, core::slice::from_ref(GenericArray::from_slice(block)));
}

/// AES-128 in software (the `aes` crate: "fixsliced", constant-time code).
#[inline(never)]
pub fn aes_soft(cipher: &aes::Aes128, block: &mut [u8; 16]) {
    cipher.encrypt_block(GenericArray::from_mut_slice(block));
}

/// The nRF52833 ECB peripheral (Product Specification, "ECB" chapter).
///
/// You give it the address of 48 bytes in RAM (key, cleartext, ciphertext),
/// start it, and it writes the ciphertext there itself (EasyDMA) while the
/// CPU is free.
pub mod ecb {
    use super::*;

    const BASE: usize = 0x4000_E000;
    const TASKS_STARTECB: *mut u32 = BASE as *mut u32;
    const EVENTS_ENDECB: *mut u32 = (BASE + 0x100) as *mut u32;
    const EVENTS_ERRORECB: *mut u32 = (BASE + 0x104) as *mut u32;
    const ECBDATAPTR: *mut u32 = (BASE + 0x504) as *mut u32;

    /// The layout the peripheral reads and writes. Must be in RAM.
    #[repr(C, align(4))]
    pub struct Data {
        pub key: [u8; 16],
        pub cleartext: [u8; 16],
        pub ciphertext: [u8; 16],
    }

    /// Encrypt `data.cleartext` into `data.ciphertext`. Returns false if the
    /// peripheral reported an error.
    #[inline(never)]
    pub fn encrypt(data: &mut Data) -> bool {
        unsafe {
            ECBDATAPTR.write_volatile(data as *mut Data as u32);
            EVENTS_ENDECB.write_volatile(0);
            EVENTS_ERRORECB.write_volatile(0);
            // Key and cleartext must be in RAM before the peripheral looks.
            compiler_fence(Ordering::SeqCst);
            TASKS_STARTECB.write_volatile(1);
            // Busy-wait. A real program could sleep or do other work here.
            loop {
                if EVENTS_ENDECB.read_volatile() != 0 {
                    break;
                }
                if EVENTS_ERRORECB.read_volatile() != 0 {
                    return false;
                }
            }
            // The peripheral wrote `ciphertext` behind the compiler's back.
            compiler_fence(Ordering::SeqCst);
            let out = core::ptr::read_volatile(&data.ciphertext);
            data.ciphertext = out;
        }
        true
    }
}

/// FIPS-197 Appendix C.1: the official AES-128 test vector.
pub const FIPS_KEY: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];
pub const FIPS_PLAIN: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];
pub const FIPS_CIPHER: [u8; 16] = [
    0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4, 0xc5, 0x5a,
];

/// SHA-256("abc") from FIPS 180-2, to check HMAC's building block works.
pub const SHA256_ABC: [u8; 32] = [
    0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
    0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
];

pub fn sha256_abc_ok() -> bool {
    use sha2::Digest;
    let d: [u8; 32] = Sha256::digest(black_box(b"abc")).into();
    d == SHA256_ABC
}

/// HMAC with the key already absorbed: what `Hmac::new_from_slice` produces.
/// It holds two SHA-256 states (key XOR ipad, key XOR opad), so the two
/// key-block compressions happen once instead of on every signature.
pub type PreparedHmac = Hmac<Sha256>;

pub fn prepare(key: &[u8; 32]) -> PreparedHmac {
    <Hmac<Sha256> as Mac>::new_from_slice(key).expect("any key size")
}

/// Same result as [`hmac_sign`], starting from a prepared key.
#[inline(never)]
pub fn hmac_sign_prepared(prepared: &PreparedHmac, nonce: &[u8; 32]) -> [u8; 32] {
    let mut mac = prepared.clone();
    mac.update(nonce);
    mac.finalize().into_bytes().into()
}
