//! The DWT event counters: counting *instructions*, not just cycles.
//!
//! `CYCCNT` counts time. Five more 8-bit counters in the DWT count where the
//! time went, and the ARMv7-M Architecture Reference Manual (section C1.8)
//! gives the formula that turns them into an instruction count:
//!
//! ```text
//! instructions = CYCCNT - CPICNT - EXCCNT - SLEEPCNT - LSUCNT + FOLDCNT
//! ```
//!
//! | counter    | counts                                                        |
//! |------------|---------------------------------------------------------------|
//! | `CPICNT`   | extra cycles of multi-cycle instructions and fetch stalls      |
//! | `EXCCNT`   | cycles spent entering and leaving exceptions (interrupts)      |
//! | `SLEEPCNT` | cycles asleep (`wfi`/`wfe`)                                    |
//! | `LSUCNT`   | extra cycles spent waiting on loads and stores                 |
//! | `FOLDCNT`  | instructions that took **zero** cycles ("folded" away)         |
//!
//! They are only 8 bits wide and wrap at 256, so they suit short snippets.

use core::hint::black_box;

const CTRL: *mut u32 = 0xE000_1000 as *mut u32;
const CYCCNT: *const u32 = 0xE000_1004 as *const u32;
const CPICNT: *const u32 = 0xE000_1008 as *const u32;
const EXCCNT: *const u32 = 0xE000_100C as *const u32;
const SLEEPCNT: *const u32 = 0xE000_1010 as *const u32;
const LSUCNT: *const u32 = 0xE000_1014 as *const u32;
const FOLDCNT: *const u32 = 0xE000_1018 as *const u32;

/// DWT.CTRL bits 17..=21: CPIEVTENA, EXCEVTENA, SLEEPEVTENA, LSUEVTENA, FOLDEVTENA.
const EVENTS_ENABLE: u32 = 0b11111 << 17;

/// Start the five event counters. The cycle counter must already be on
/// ([`crate::Cycles::enable`]).
pub fn enable() {
    unsafe { CTRL.write_volatile(CTRL.read_volatile() | EVENTS_ENABLE) };
}

/// All six counters at one moment.
#[derive(Clone, Copy)]
pub struct Snapshot {
    cyc: u32,
    cpi: u32,
    exc: u32,
    sleep: u32,
    lsu: u32,
    fold: u32,
}

impl Snapshot {
    /// From the six registers in address order, as `ldm` reads them.
    pub fn from_raw(r: [u32; 6]) -> Self {
        Snapshot { cyc: r[0], cpi: r[1], exc: r[2], sleep: r[3], lsu: r[4], fold: r[5] }
    }
}

/// Read the six counters from Rust (simple, but not exact enough for
/// single instructions; [`crate::count_asm!`] reads them in assembly).
#[inline(always)]
pub fn snapshot() -> Snapshot {
    unsafe {
        Snapshot {
            cyc: CYCCNT.read_volatile(),
            cpi: CPICNT.read_volatile(),
            exc: EXCCNT.read_volatile(),
            sleep: SLEEPCNT.read_volatile(),
            lsu: LSUCNT.read_volatile(),
            fold: FOLDCNT.read_volatile(),
        }
    }
}

/// What happened between two snapshots.
#[derive(Clone, Copy, Default)]
pub struct Counts {
    pub cycles: u32,
    pub cpi: u32,
    pub exc: u32,
    pub sleep: u32,
    pub lsu: u32,
    pub fold: u32,
}

impl Counts {
    pub fn between(a: Snapshot, b: Snapshot) -> Self {
        let d8 = |x: u32, y: u32| y.wrapping_sub(x) & 0xFF;
        Counts {
            cycles: b.cyc.wrapping_sub(a.cyc),
            cpi: d8(a.cpi, b.cpi),
            exc: d8(a.exc, b.exc),
            sleep: d8(a.sleep, b.sleep),
            lsu: d8(a.lsu, b.lsu),
            fold: d8(a.fold, b.fold),
        }
    }

    /// The Architecture Reference Manual's formula.
    pub fn instructions(&self) -> u32 {
        (self.cycles + self.fold).saturating_sub(self.cpi + self.exc + self.sleep + self.lsu)
    }
}

/// Per-copy counts from two runs with `short` and `long` copies, in tenths.
pub struct PerCopy {
    pub cycles: crate::Tenths,
    pub instructions: crate::Tenths,
    pub cpi: crate::Tenths,
    pub lsu: crate::Tenths,
    pub fold: crate::Tenths,
}

impl PerCopy {
    pub fn from_runs(short: Counts, long: Counts, extra_copies: u32) -> Self {
        // The event counters are 8 bits, but a difference taken modulo 256 is
        // still right as long as the true difference is below 256 (fine for
        // anything under 16 cycles per copy with 16 extra copies).
        // A difference of 240..=255 is really a small negative one (noise
        // making the long run look a little faster) and counts as 0.
        let d8 = |s: u32, l: u32| match l.wrapping_sub(s) & 0xFF {
            d if d >= 240 => 0,
            d => d,
        };
        let cycles = long.cycles.saturating_sub(short.cycles);
        let cpi = d8(short.cpi, long.cpi);
        let lsu = d8(short.lsu, long.lsu);
        let fold = d8(short.fold, long.fold);
        let other = d8(short.exc, long.exc) + d8(short.sleep, long.sleep);
        let instructions = (cycles + fold).saturating_sub(cpi + lsu + other);
        let per = |x: u32| crate::Tenths(x * 10 / extra_copies);
        PerCopy {
            cycles: per(cycles),
            instructions: per(instructions),
            cpi: per(cpi),
            lsu: per(lsu),
            fold: per(fold),
        }
    }
}

/// Run `f` `runs` times and keep the run with the fewest cycles.
#[inline(always)]
pub fn min_of(runs: u32, mut f: impl FnMut() -> Counts) -> Counts {
    let mut best = Counts { cycles: u32::MAX, ..Counts::default() };
    // `black_box`: if the compiler knows the count, it unrolls the loop into
    // `runs` separate copies of the code, and every copy then runs only once,
    // from cold flash. Keeping it a real loop means runs 2.. reuse warm code.
    for _ in 0..black_box(runs) {
        let c = f();
        if c.cycles < best.cycles {
            best = c;
        }
    }
    best
}
