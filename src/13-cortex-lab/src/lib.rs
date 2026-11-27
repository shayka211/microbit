//! Shared tools for the Cortex-M4 lab. Level 0: a cycle counter.
//!
//! The Cortex-M4 has a debug block called the DWT (Data Watchpoint and
//! Trace unit). Its register `CYCCNT` at `0xE000_1004` counts up by one on
//! every CPU clock cycle (64 MHz on the nRF52833, so 1 cycle = 15.625 ns).
//!
//! # Why the "difference" method
//!
//! The obvious way to time an instruction is
//!
//! ```text
//! ldr t0, [CYCCNT]
//! <instruction>
//! ldr t1, [CYCCNT]
//! ```
//!
//! and then subtract the cost of the two reads, measured by timing nothing.
//! That gives wrong answers on the M4: two `ldr`s in a row overlap (the
//! second one costs 1 cycle), but put anything between them and the first
//! one costs its full 2. So "timing nothing" measures 1 cycle of overhead
//! when the real overhead is 2, and every result comes out 1 too high.
//!
//! Instead, [`time_asm!`] times **32 copies** and **16 copies** of the
//! instruction and divides the difference by 16. Whatever the counter reads
//! cost, it is the same in both, so it cancels out.
//!
//! Repeating copies also decides *what* you measure:
//!
//! * copies that use the previous copy's result (`adds x, x, #1`) measure
//!   **latency**: how long until the result is ready;
//! * copies that don't (`udiv q, n, d` with fixed `n`, `d`) measure
//!   **throughput**: how often the unit can start a new one.
//!
//! [`Cycles::time`] applies the same idea to Rust closures: it times `f()`
//! twice in a row and once, and returns the difference.
//!
//! Every measurement is repeated [`RUNS`] times and the fastest is kept,
//! which removes one-off stalls such as the first fetch from flash.
#![no_std]

use core::fmt;
use core::hint::black_box;
use core::sync::atomic::{compiler_fence, Ordering};

use cortex_m::peripheral::{DCB, DWT};

pub mod events;
pub mod icache;

/// Address of `DWT.CYCCNT`, the cycle counter register.
pub const CYCCNT: u32 = 0xE000_1004;

/// How many times each measurement is repeated (the minimum is kept).
pub const RUNS: u32 = 16;

/// A cycle count with one decimal, stored in tenths (`Tenths(15)` = 1.5).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tenths(pub u32);

impl fmt::Display for Tenths {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Build the text first so width/alignment flags (`{:>6}`) apply to it.
        let mut buf = [0u8; 16];
        let mut w = Buf { buf: &mut buf, len: 0 };
        fmt::write(&mut w, format_args!("{}.{}", self.0 / 10, self.0 % 10))?;
        let len = w.len;
        f.pad(core::str::from_utf8(&buf[..len]).unwrap_or("?"))
    }
}

struct Buf<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl fmt::Write for Buf<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        self.buf.get_mut(self.len..end).ok_or(fmt::Error)?.copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Run `f` `runs` times and return the smallest result.
#[inline(always)]
pub fn min_of(runs: u32, mut f: impl FnMut() -> u32) -> u32 {
    let mut best = u32::MAX;
    // `black_box`: if the compiler knows the count, it unrolls the loop into
    // `runs` separate copies of the code, and every copy then runs only once,
    // from cold flash. Keeping it a real loop means runs 2.. reuse warm code.
    for _ in 0..black_box(runs) {
        best = best.min(f());
    }
    best
}

/// One raw sample: the counter difference across `f`, overhead included.
#[inline(always)]
pub fn sample<R>(f: impl FnOnce() -> R) -> u32 {
    let t0 = DWT::cycle_count();
    compiler_fence(Ordering::SeqCst);
    black_box(f());
    compiler_fence(Ordering::SeqCst);
    DWT::cycle_count().wrapping_sub(t0)
}

/// One raw sample of an `asm!` template, overhead included.
///
/// The generated code is exactly:
///
/// ```text
/// <setup>            @ optional, not timed
/// ldr t0, [cyc]      @ read CYCCNT
/// <your instruction(s)>
/// ldr t1, [cyc]      @ read CYCCNT again
/// ```
///
/// Several instructions go in one string, separated by `\n`.
/// Extra operands are passed through to `asm!`, e.g.
/// `raw_asm!("udiv {q}, {n}, {d}", q = out(reg) _, n = in(reg) 100u32, d = in(reg) 7u32)`.
///
/// `setup = "..."` loads registers you can't pass as operands, such as FPU
/// registers:
/// `raw_asm!(setup = "vmov s0, {a}", "vsqrt.f32 s0, s0", a = in(reg) 2.0f32.to_bits(), out("s0") _)`.
#[macro_export]
macro_rules! raw_asm {
    // Internal form: [setup templates] [timed templates] operands...
    (@ [$($setup:literal),*] [$($instr:literal),*] $($operands:tt)*) => {{
        let t0: u32;
        let t1: u32;
        // `out` (not `lateout`) guarantees t0/t1 never share a register with
        // an input of the instruction under test.
        unsafe {
            core::arch::asm!(
                $($setup,)*
                "ldr {t0}, [{cyc}]",
                $($instr,)*
                "ldr {t1}, [{cyc}]",
                cyc = in(reg) $crate::CYCCNT,
                t0 = out(reg) t0,
                t1 = out(reg) t1,
                $($operands)*
            );
        }
        t1.wrapping_sub(t0)
    }};
    (setup = $setup:literal, $instr:literal $(, $($operands:tt)*)?) => {
        $crate::raw_asm!(@ [$setup] [$instr] $($($operands)*)?)
    };
    ($instr:literal $(, $($operands:tt)*)?) => {
        $crate::raw_asm!(@ [] [$instr] $($($operands)*)?)
    };
}

/// Cycles per copy of an `asm!` template, as [`Tenths`], using the
/// difference method (32 copies minus 16 copies, divided by 16).
///
/// `time_asm!(cycles, "adds {x}, {x}, #1", x = inout(reg) 0u32 => _)`, or
/// with an untimed setup: `time_asm!(cycles, setup = "vmov s0, {a}", "vsqrt.f32 s0, s0", ...)`.
///
/// The setup runs once, before all the copies.
#[macro_export]
macro_rules! time_asm {
    // Built on `count_asm!`. An earlier version read CYCCNT with a single
    // `ldr` on each side; it gave fractional results for 32-bit instructions
    // (`add.w` = 1.6) that `count_asm!` shows are not real (1.0).
    (@ $cycles:expr, [$($setup:literal)?], $instr:literal $(, $($operands:tt)*)?) => {{
        let _: &$crate::Cycles = &$cycles;
        $crate::count_asm!(@ [$($setup)?], $instr $(, $($operands)*)?).cycles
    }};
    ($cycles:expr, setup = $setup:literal, $instr:literal $(, $($operands:tt)*)?) => {
        $crate::time_asm!(@ $cycles, [$setup], $instr $(, $($operands)*)?)
    };
    ($cycles:expr, $instr:literal $(, $($operands:tt)*)?) => {
        $crate::time_asm!(@ $cycles, [], $instr $(, $($operands)*)?)
    };
}

/// Like [`time_asm!`], but reads all the DWT event counters and returns an
/// [`events::PerCopy`]: cycles, instructions, and where the extra cycles went.
///
/// Uses 16 and 32 copies. Call [`events::enable`] first.
///
/// The six counters sit next to each other (`0xE000_1004..=0xE000_1018`),
/// so a single `ldm` reads them all, *inside* the asm block:
///
/// ```text
/// ldm {dwt}, {r0-r5}   @ snapshot before
/// stm {a},   {r0-r5}
/// <copies>
/// ldm {dwt}, {r0-r5}   @ snapshot after
/// stm {b},   {r0-r5}
/// ```
///
/// Reading them from Rust instead lets the compiler arrange the code around
/// the 8-copy and 16-copy versions differently, and then the overhead no
/// longer cancels out. Your instruction must not use r0-r5.
#[macro_export]
macro_rules! count_asm {
    (@ [$($setup:literal)?], $instr:literal $(, $($operands:tt)*)?) => {{
        let mut run = |long: bool| {
            let mut a = [0u32; 6];
            let mut b = [0u32; 6];
            unsafe {
                if long {
                    $crate::count_asm!(@one [$instr, $instr, $instr, $instr, $instr, $instr, $instr, $instr,
                        $instr, $instr, $instr, $instr, $instr, $instr, $instr, $instr,
                        $instr, $instr, $instr, $instr, $instr, $instr, $instr, $instr,
                        $instr, $instr, $instr, $instr, $instr, $instr, $instr, $instr],
                        [$($setup)?], a, b $(, $($operands)*)?);
                } else {
                    $crate::count_asm!(@one [$instr, $instr, $instr, $instr, $instr, $instr, $instr, $instr,
                        $instr, $instr, $instr, $instr, $instr, $instr, $instr, $instr],
                        [$($setup)?], a, b $(, $($operands)*)?);
                }
            }
            $crate::events::Counts::between(
                $crate::events::Snapshot::from_raw(a),
                $crate::events::Snapshot::from_raw(b),
            )
        };
        let short = $crate::events::min_of($crate::RUNS, || run(false));
        let long = $crate::events::min_of($crate::RUNS, || run(true));
        $crate::events::PerCopy::from_runs(short, long, 16)
    }};
    // The copies are written out, not `.rept`: the compiler sizes an asm
    // block by counting its lines, and `.rept 16` would look like one line.
    // Too small a guess and the branches around the block can't reach.
    (@one [$($copy:literal),+], [$($setup:literal)?], $a:ident, $b:ident $(, $($operands:tt)*)?) => {
        core::arch::asm!(
            $($setup,)?
            "ldm {dwt}, {{r0-r5}}",
            "stm {sa}, {{r0-r5}}",
            $($copy,)+
            "ldm {dwt}, {{r0-r5}}",
            "stm {sb}, {{r0-r5}}",
            dwt = in(reg) 0xE000_1004u32,
            sa = in(reg) $a.as_mut_ptr(),
            sb = in(reg) $b.as_mut_ptr(),
            $($($operands)*,)?
            out("r0") _, out("r1") _, out("r2") _, out("r3") _, out("r4") _, out("r5") _,
        )
    };
    (setup = $setup:literal, $instr:literal $(, $($operands:tt)*)?) => {
        $crate::count_asm!(@ [$setup], $instr $(, $($operands)*)?)
    };
    ($instr:literal $(, $($operands:tt)*)?) => {
        $crate::count_asm!(@ [], $instr $(, $($operands)*)?)
    };
}

/// The cycle counter, switched on. Holding one proves it is running.
pub struct Cycles {
    _private: (),
}

impl Cycles {
    /// Switch the cycle counter on.
    ///
    /// Takes the core peripherals by `&mut` only to prove nobody else is
    /// configuring the debug blocks at the same time.
    pub fn enable(dcb: &mut DCB, dwt: &mut DWT) -> Self {
        // DEMCR.TRCENA: power up the DWT/ITM blocks. Without this the DWT
        // registers read as 0 when no debugger has turned them on.
        dcb.enable_trace();
        // DWT.CTRL.CYCCNTENA: start counting.
        dwt.enable_cycle_counter();
        Cycles { _private: () }
    }

    /// Cycles taken by one call of `f`, with the difference method:
    /// (time of `f(); f()`) minus (time of `f()`).
    #[inline(always)]
    pub fn time<R>(&self, f: impl Fn() -> R) -> Tenths {
        let once = min_of(RUNS, || sample(|| black_box(f())));
        let twice = min_of(RUNS, || {
            sample(|| {
                black_box(f());
                black_box(f())
            })
        });
        Tenths(twice.saturating_sub(once) * 10)
    }

    /// Raw counter value: cycles since the counter was enabled (it wraps
    /// every 2^32 cycles, about 67 seconds at 64 MHz).
    pub fn now(&self) -> u32 {
        DWT::cycle_count()
    }
}
