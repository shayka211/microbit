//! The different ways Rust can add two `u32`s.
//!
//! Each one is its own non-inlined function with a fixed symbol name, so you
//! can read exactly what the compiler made of it:
//!
//! ```sh
//! llvm-objdump -d --triple=thumbv7em-none-eabihf \
//!   --disassemble-symbols=lab_add_plain,lab_add_checked,lab_add_strict \
//!   ../../target/thumbv7em-none-eabihf/release/cycles
//! ```
//!
//! Build with `cargo build` (debug) instead of `--release` and look at
//! `lab_add_plain` again: in debug builds `a + b` gets an overflow check that
//! panics, exactly like `lab_add_strict`. In release builds the check is off
//! (unless the profile sets `overflow-checks = true`) and `+` wraps.

/// Baseline: the cost of calling a function and returning a value.
#[no_mangle]
#[inline(never)]
pub fn lab_add_none(a: u32, _b: u32) -> u32 {
    a
}

/// `a + b`: in release, a plain `adds`; in debug, a panicking check.
#[no_mangle]
#[inline(never)]
pub fn lab_add_plain(a: u32, b: u32) -> u32 {
    a + b
}

/// Always wraps around, in every build. Same machine code as release `+`.
#[no_mangle]
#[inline(never)]
pub fn lab_add_wrapping(a: u32, b: u32) -> u32 {
    a.wrapping_add(b)
}

/// `None` on overflow. Uses the carry flag that `adds` sets anyway.
#[no_mangle]
#[inline(never)]
pub fn lab_add_checked(a: u32, b: u32) -> Option<u32> {
    a.checked_add(b)
}

/// Panics on overflow: what `a + b` does in a debug build.
#[no_mangle]
#[inline(never)]
pub fn lab_add_strict(a: u32, b: u32) -> u32 {
    a.checked_add(b).expect("overflow")
}

/// Stops at `u32::MAX` instead of wrapping.
#[no_mangle]
#[inline(never)]
pub fn lab_add_saturating(a: u32, b: u32) -> u32 {
    a.saturating_add(b)
}

/// Signed saturating add. The M4 has a single instruction for this (`qadd`);
/// does the compiler use it?
#[no_mangle]
#[inline(never)]
pub fn lab_add_saturating_i32(a: u32, b: u32) -> u32 {
    // Takes u32 so it can be timed exactly like the others; the add is i32.
    (a as i32).saturating_add(b as i32) as u32
}
