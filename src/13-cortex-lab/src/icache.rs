//! The nRF52833 flash instruction cache.
//!
//! This is Nordic's hardware, not Arm's: the Cortex-M4 itself has no cache.
//! The flash controller (NVMC, base `0x4001_E000`) has a small instruction
//! cache in front of flash. It is OFF after reset, which means every
//! instruction fetch waits on flash. Turning it on changes cycle counts, so
//! the lab measures with it off and on.
//!
//! Register offsets are from the nRF52833 Product Specification, NVMC chapter.

const ICACHECNF: *mut u32 = 0x4001_E540 as *mut u32;
const IHIT: *mut u32 = 0x4001_E548 as *mut u32;
const IMISS: *mut u32 = 0x4001_E54C as *mut u32;

const CACHEEN: u32 = 1 << 0;
/// Count hits and misses in IHIT / IMISS.
const CACHEPROFEN: u32 = 1 << 8;

/// Turn the cache (and its hit/miss counters) on or off.
pub fn set(enabled: bool) {
    let value = if enabled { CACHEEN | CACHEPROFEN } else { 0 };
    unsafe { ICACHECNF.write_volatile(value) };
    // Make sure the change has happened before the next instruction fetch.
    cortex_m::asm::dsb();
    cortex_m::asm::isb();
}

/// Reset the hit and miss counters to 0.
pub fn reset_stats() {
    unsafe {
        IHIT.write_volatile(0);
        IMISS.write_volatile(0);
    }
}

/// `(hits, misses)` since the last [`reset_stats`].
pub fn stats() -> (u32, u32) {
    unsafe { (IHIT.read_volatile(), IMISS.read_volatile()) }
}
