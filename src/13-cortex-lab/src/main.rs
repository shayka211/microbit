//! Level 0: the cycle counter.
//!
//! Switches on the DWT cycle counter, then times instructions with the
//! difference method (see `lib.rs`), first with the nRF52 flash cache off and
//! then on. Results come out over RTT.
//!
//! Each row is "cycles per copy" when the instruction is repeated:
//!
//! * **chain**: every copy needs the previous copy's result -> latency
//! * **indep**: copies don't depend on each other     -> throughput
//!
//! The "TRM" column is the Cortex-M4 Technical Reference Manual's timing
//! table. Where the board disagrees, the board is right.
#![no_std]
#![no_main]

use core::arch::asm;
use core::hint::black_box;

use cortex_lab::{count_asm, events, icache, time_asm, Cycles, Tenths};
use cortex_m_rt::entry;
use panic_rtt_target as _;
use rtt_target::{rprintln, rtt_init_print};

mod arith;
mod crypto;

/// An immutable static ends up in `.rodata`, which lives in flash.
static IN_FLASH: u32 = 0xC0FF_EE00;

#[entry]
fn main() -> ! {
    // Block (instead of dropping text) when the 4 KB buffer is full and the
    // PC hasn't read it yet. The default 1 KB non-blocking buffer loses lines.
    rtt_init_print!(BlockIfFull, 4096);
    let mut cp = cortex_m::Peripherals::take().unwrap();
    let cycles = Cycles::enable(&mut cp.DCB, &mut cp.DWT);

    rprintln!("== Level 0: the cycle counter ==");
    rprintln!("CPU clock 64 MHz, so 1 cycle = 15.625 ns");
    rprintln!("each row: cycles per copy = (32 copies - 16 copies) / 16");

    // Hardware divide by zero does not fault by default: it returns 0.
    let q: u32;
    unsafe {
        asm!("udiv {q}, {n}, {d}", q = out(reg) q, n = in(reg) 7u32, d = in(reg) black_box(0u32));
    }
    rprintln!("udiv 7 / 0 = {} (no fault, because SCB.CCR.DIV_0_TRP is off)", q);

    for cache in [false, true] {
        rprintln!("");
        rprintln!("-- flash cache {} --", if cache { "ON" } else { "OFF (state after reset)" });
        icache::set(cache);
        icache::reset_stats();
        suite(&cycles);
        if cache {
            let (hits, misses) = icache::stats();
            rprintln!("cache during this run: {} hits, {} misses", hits, misses);
        }
    }

    // The rest runs once, with the cache on.
    events::enable();
    instruction_counts();
    special_values(&cycles);
    rust_adds(&cycles);
    division_by_constant(&cycles);
    crypto_bench(&cycles);

    rprintln!("");
    rprintln!("done");
    loop {
        cortex_m::asm::wfi();
    }
}

fn header(title: &str) {
    rprintln!("  {:<36}{:>6}   {}", title, "got", "TRM");
}

fn row(name: &str, got: Tenths, expected: &str) {
    rprintln!("  {:<36}{:>6}   {}", name, got, expected);
}

fn suite(cycles: &Cycles) {
    // --- asm::delay: a `subs` + `bne` loop that runs n + 1 times ---
    let n = 64_000;
    let t0 = cycles.now();
    cortex_m::asm::delay(n);
    let dt = cycles.now().wrapping_sub(t0);
    rprintln!(
        "  asm::delay({}) took {} cycles = {} cycles per loop",
        n,
        dt,
        Tenths(((dt as u64 * 10) / (n as u64 + 1)) as u32)
    );

    header("integer");
    row("nop", time_asm!(cycles, "nop"), "1 (may be dropped)");
    row(
        "adds  x, x, #1          chain",
        time_asm!(cycles, "adds {x}, {x}, #1", x = inout(reg) 0u32 => _),
        "1",
    );
    row(
        "add.w x, x, #1 (32-bit) chain",
        time_asm!(cycles, "add.w {x}, {x}, #1", x = inout(reg) 0u32 => _),
        "1",
    );
    row(
        "mul   x, x, y           chain",
        time_asm!(cycles, "mul {x}, {x}, {y}", x = inout(reg) 3u32 => _, y = in(reg) 5u32),
        "1",
    );
    row(
        "umull lo, hi, a, b      indep",
        time_asm!(
            cycles,
            "umull {lo}, {hi}, {a}, {b}",
            lo = out(reg) _,
            hi = out(reg) _,
            a = in(reg) 0xDEAD_BEEFu32,
            b = in(reg) 0x1234_5678u32
        ),
        "1",
    );
    row(
        "clz   x, x              chain",
        time_asm!(cycles, "clz {x}, {x}", x = inout(reg) 0x0000_F000u32 => _),
        "1",
    );

    header("division (time depends on the numbers)");
    let udiv = |n: u32, d: u32| {
        time_asm!(cycles, "udiv {q}, {n}, {d}", q = out(reg) _, n = in(reg) n, d = in(reg) d)
    };
    row("udiv 100 / 10           indep", udiv(100, 10), "2..12");
    row("udiv 0xFFFF_FFFF / 0xFFFF indep", udiv(0xFFFF_FFFF, 0xFFFF), "2..12");
    row("udiv 0xFFFF_FFFF / 3    indep", udiv(0xFFFF_FFFF, 3), "2..12");
    row("udiv 7 / 0              indep", udiv(7, 0), "2..12");

    header("memory");
    let in_ram: u32 = black_box(0x1234_5678);
    let mut slot: u32 = 0;
    let ram = &in_ram as *const u32;
    let flash = core::ptr::addr_of!(IN_FLASH);
    row(
        "ldr v, [ram]            indep",
        time_asm!(cycles, "ldr {v}, [{p}]", v = out(reg) _, p = in(reg) ram),
        "2, 1 when loads overlap",
    );
    row(
        "ldr v, [flash]          indep",
        time_asm!(cycles, "ldr {v}, [{p}]", v = out(reg) _, p = in(reg) flash),
        "2 + wait states",
    );
    row(
        "ldr v, [ram]; adds v    use result",
        time_asm!(cycles, "ldr {v}, [{p}]\nadds {v}, {v}, #1", v = out(reg) _, p = in(reg) ram),
        "2 + 1",
    );
    let words: [u32; 2] = black_box([0x1122_3344, 0x5566_7788]);
    let unaligned = (words.as_ptr() as usize + 1) as *const u32;
    row(
        "ldr v, [ram + 1] unaligned indep",
        time_asm!(cycles, "ldr {v}, [{p}]", v = out(reg) _, p = in(reg) unaligned),
        "split into 2 bus accesses",
    );
    row(
        "str v, [ram]            indep",
        time_asm!(
            cycles,
            "str {v}, [{p}]",
            v = in(reg) 7u32,
            p = in(reg) core::ptr::addr_of_mut!(slot)
        ),
        "1 (store buffer)",
    );

    header("branches");
    row("b (taken, forward)", time_asm!(cycles, "b 2f\n2:"), "1 + refill (1..3)");

    header("FPU (single precision only)");
    let (a, b) = (1.5f32.to_bits(), 2.25f32.to_bits());
    row(
        "vmul.f32 s0, s0, s1     chain",
        time_asm!(
            cycles,
            setup = "vmov s0, {a}\nvmov s1, {b}",
            "vmul.f32 s0, s0, s1",
            a = in(reg) a,
            b = in(reg) b,
            out("s0") _,
            out("s1") _
        ),
        "1",
    );
    row(
        "vmul.f32 s2, s0, s1     indep",
        time_asm!(
            cycles,
            setup = "vmov s0, {a}\nvmov s1, {b}",
            "vmul.f32 s2, s0, s1",
            a = in(reg) a,
            b = in(reg) b,
            out("s0") _,
            out("s1") _,
            out("s2") _
        ),
        "1",
    );
    row(
        "vdiv.f32 s0, s0, s1     chain",
        time_asm!(
            cycles,
            setup = "vmov s0, {a}\nvmov s1, {b}",
            "vdiv.f32 s0, s0, s1",
            a = in(reg) a,
            b = in(reg) b,
            out("s0") _,
            out("s1") _
        ),
        "14",
    );
    row(
        "vdiv.f32 s2, s0, s1     indep",
        time_asm!(
            cycles,
            setup = "vmov s0, {a}\nvmov s1, {b}",
            "vdiv.f32 s2, s0, s1",
            a = in(reg) a,
            b = in(reg) b,
            out("s0") _,
            out("s1") _,
            out("s2") _
        ),
        "14 (divider not pipelined?)",
    );
    row(
        "vdiv.f32 s2 + 10 x adds  indep",
        time_asm!(
            cycles,
            setup = "vmov s0, {a}\nvmov s1, {b}",
            "vdiv.f32 s2, s0, s1\nadds {x}, {x}, #1\nadds {x}, {x}, #1\nadds {x}, {x}, #1\nadds {x}, {x}, #1\nadds {x}, {x}, #1\nadds {x}, {x}, #1\nadds {x}, {x}, #1\nadds {x}, {x}, #1\nadds {x}, {x}, #1\nadds {x}, {x}, #1",
            x = inout(reg) 0u32 => _,
            a = in(reg) a,
            b = in(reg) b,
            out("s0") _,
            out("s1") _,
            out("s2") _
        ),
        "14 if the adds hide inside",
    );
    row(
        "vdiv.f32 s0 + vmov r, s0 chain",
        time_asm!(
            cycles,
            setup = "vmov s0, {a}\nvmov s1, {b}",
            "vdiv.f32 s0, s0, s1\nvmov {r}, s0",
            r = out(reg) _,
            a = in(reg) a,
            b = in(reg) b,
            out("s0") _,
            out("s1") _
        ),
        "14 + 1",
    );
    row(
        "vsqrt.f32 s0, s0        chain",
        time_asm!(cycles, setup = "vmov s0, {a}", "vsqrt.f32 s0, s0", a = in(reg) a, out("s0") _),
        "14",
    );

    header("Rust code (one call, incl. black_box)");
    let (a32, b32) = (black_box(1.1f32), black_box(3.3f32));
    let (a64, b64) = (black_box(1.1f64), black_box(3.3f64));
    let (n64, d64) = (black_box(0xDEAD_BEEF_CAFEu64), black_box(12_345u64));
    row("f32 a * b", cycles.time(|| black_box(a32) * black_box(b32)), "vmul.f32");
    row("f64 a * b", cycles.time(|| black_box(a64) * black_box(b64)), "software __muldf3");
    row("f32 a / b", cycles.time(|| black_box(a32) / black_box(b32)), "vdiv.f32");
    row("f64 a / b", cycles.time(|| black_box(a64) / black_box(b64)), "software __divdf3");
    row("u64 n / d", cycles.time(|| black_box(n64) / black_box(d64)), "software __udivmoddi4");
}

/// Cycles versus instructions: the DWT event counters (see `events.rs`).
fn instruction_counts() {
    rprintln!("");
    rprintln!("-- cycles vs instructions (DWT event counters, per copy) --");
    rprintln!(
        "  {:<28}{:>7}{:>7}{:>7}{:>7}{:>7}",
        "", "cycles", "instrs", "CPI+", "LSU+", "folded"
    );
    let show = |name: &str, c: events::PerCopy| {
        rprintln!(
            "  {:<28}{:>7}{:>7}{:>7}{:>7}{:>7}",
            name, c.cycles, c.instructions, c.cpi, c.lsu, c.fold
        );
    };
    let in_ram: u32 = black_box(1);
    let ram = &in_ram as *const u32;
    let (a, b) = (1.5f32.to_bits(), 2.25f32.to_bits());

    show("nop", count_asm!("nop"));
    show("adds x, x, #1", count_asm!("adds {x}, {x}, #1", x = inout(reg) 0u32 => _));
    show("add.w x, x, #1 (32-bit)", count_asm!("add.w {x}, {x}, #1", x = inout(reg) 0u32 => _));
    show("mul x, x, y (chain)", count_asm!("mul {x}, {x}, {y}", x = inout(reg) 3u32 => _, y = in(reg) 5u32));
    show(
        "umull lo, hi, a, b (indep)",
        count_asm!(
            "umull {lo}, {hi}, {a}, {b}",
            lo = out(reg) _,
            hi = out(reg) _,
            a = in(reg) 0xDEAD_BEEFu32,
            b = in(reg) 0x1234_5678u32
        ),
    );
    show("clz x, x (chain)", count_asm!("clz {x}, {x}", x = inout(reg) 0xF000u32 => _));
    show(
        "vmul.f32 s0, s0, s1 (chain)",
        count_asm!(
            setup = "vmov s0, {a}\nvmov s1, {b}",
            "vmul.f32 s0, s0, s1",
            a = in(reg) a,
            b = in(reg) b,
            out("s0") _,
            out("s1") _
        ),
    );
    show(
        "nop + adds (pair)",
        count_asm!("nop\nadds {x}, {x}, #1", x = inout(reg) 0u32 => _),
    );
    show(
        "udiv 0xFFFF_FFFF / 3",
        count_asm!("udiv {q}, {n}, {d}", q = out(reg) _, n = in(reg) u32::MAX, d = in(reg) 3u32),
    );
    show("ldr v, [ram] (stream)", count_asm!("ldr {v}, [{p}]", v = out(reg) _, p = in(reg) ram));
    show(
        "ldr v, [ram]; adds v",
        count_asm!("ldr {v}, [{p}]\nadds {v}, {v}, #1", v = out(reg) _, p = in(reg) ram),
    );
    show("b (taken, forward)", count_asm!("b 2f\n2:"));
    show(
        "vdiv.f32 s0, s0, s1 (chain)",
        count_asm!(
            setup = "vmov s0, {a}\nvmov s1, {b}",
            "vdiv.f32 s0, s0, s1",
            a = in(reg) a,
            b = in(reg) b,
            out("s0") _,
            out("s1") _
        ),
    );

}

/// Software floating point takes different paths for special values;
/// the hardware FPU does not.
fn special_values(cycles: &Cycles) {
    rprintln!("");
    rprintln!("-- does the time depend on the value? (one multiply, x 3.3) --");
    rprintln!("  {:<28}{:>8}{:>8}", "input", "f32 HW", "f64 SW");
    let cases: [(&str, f32, f64); 7] = [
        ("normal 1.1", 1.1, 1.1),
        ("zero", 0.0, 0.0),
        ("subnormal (tiny)", 1e-40, 1e-310),
        ("overflow (huge)", 3e38, 1.7e308),
        ("infinity", f32::INFINITY, f64::INFINITY),
        ("NaN", f32::NAN, f64::NAN),
        ("1.0 (exact)", 1.0, 1.0),
    ];
    for (name, x32, x64) in cases {
        let t32 = cycles.time(|| black_box(x32) * black_box(3.3f32));
        let t64 = cycles.time(|| black_box(x64) * black_box(3.3f64));
        rprintln!("  {:<28}{:>8}{:>8}", name, t32, t64);
    }
}

/// `a + b` in Rust compared with `adds` in assembly.
///
/// Every variant is called the same way, through a function pointer the
/// compiler can't see through (`black_box`), so the call overhead is equal
/// and the "minus call" column is what the add itself costs.
fn rust_adds(cycles: &Cycles) {
    rprintln!("");
    rprintln!("-- Rust adds: one call each, minus the call itself (disassembly: arith.rs) --");
    rprintln!("  {:<28}{:>8}{:>10}", "", "no ovf", "overflow");

    fn time_call<R>(cycles: &Cycles, f: fn(u32, u32) -> R, a: u32, b: u32) -> u32 {
        let f = black_box(f);
        cycles.time(|| f(black_box(a), black_box(b))).0
    }
    let base = time_call(cycles, arith::lab_add_none, 2, 3);
    rprintln!("  {:<28}{:>8}{:>10}", "call + return (subtracted)", Tenths(base), Tenths(base));
    let show = |name: &str, small: u32, big: u32| {
        rprintln!(
            "  {:<28}{:>8}{:>10}",
            name,
            Tenths(small.saturating_sub(base)),
            Tenths(big.saturating_sub(base))
        );
    };
    let both = |f: fn(u32, u32) -> u32| {
        (time_call(cycles, f, 2, 3), time_call(cycles, f, u32::MAX, 3))
    };
    let (s, b) = both(arith::lab_add_plain);
    show("a + b (release)", s, b);
    let (s, b) = both(arith::lab_add_wrapping);
    show("a.wrapping_add(b)", s, b);
    show(
        "a.checked_add(b)",
        time_call(cycles, arith::lab_add_checked, 2, 3),
        time_call(cycles, arith::lab_add_checked, u32::MAX, 3),
    );
    let (s, b) = both(arith::lab_add_saturating);
    show("a.saturating_add(b)", s, b);
    let (s, b) = (
        time_call(cycles, arith::lab_add_saturating_i32, 2, 3),
        time_call(cycles, arith::lab_add_saturating_i32, i32::MAX as u32, 3),
    );
    show("i32 saturating_add (qadd)", s, b);
    // Overflowing would panic, so time only the no-overflow case.
    rprintln!(
        "  {:<28}{:>8}{:>10}",
        "a.checked_add(b).expect()",
        Tenths(time_call(cycles, arith::lab_add_strict, 2, 3).saturating_sub(base)),
        "panics"
    );
}

/// Dividing by a constant the compiler knows vs. a value it doesn't.
fn division_by_constant(cycles: &Cycles) {
    rprintln!("");
    rprintln!("-- division: constant vs. unknown divisor --");
    let x = black_box(0xFFFF_FFFFu32);
    rprintln!(
        "  {:<28}{:>8}   multiply by a magic number, no udiv",
        "x / 10 (constant)",
        cycles.time(|| black_box(x) / 10)
    );
    rprintln!(
        "  {:<28}{:>8}   zero check + udiv",
        "x / d (d = 10, unknown)",
        cycles.time(|| black_box(x) / black_box(10u32))
    );
    rprintln!(
        "  {:<28}{:>8}   just a shift",
        "x / 16 (power of two)",
        cycles.time(|| black_box(x) / 16)
    );
}

/// What the authenticator's HMAC costs, and software AES vs. the ECB
/// peripheral. Runs with the flash cache off and on.
fn crypto_bench(cycles: &Cycles) {
    use aes::cipher::KeyInit;
    rprintln!("");
    rprintln!("-- crypto --");
    rprintln!(
        "  check: SHA-256(\"abc\") {}",
        if crypto::sha256_abc_ok() { "matches FIPS 180-2" } else { "WRONG" }
    );

    // Software AES and the peripheral must both give the FIPS-197 answer.
    let soft = aes::Aes128::new_from_slice(&crypto::FIPS_KEY).unwrap();
    let mut block = crypto::FIPS_PLAIN;
    crypto::aes_soft(&soft, &mut block);
    rprintln!(
        "  check: software AES {}",
        if block == crypto::FIPS_CIPHER { "matches FIPS-197" } else { "WRONG" }
    );
    let mut data = crypto::ecb::Data {
        key: crypto::FIPS_KEY,
        cleartext: crypto::FIPS_PLAIN,
        ciphertext: [0; 16],
    };
    let ok = crypto::ecb::encrypt(&mut data);
    rprintln!(
        "  check: ECB peripheral {}",
        if ok && data.ciphertext == crypto::FIPS_CIPHER { "matches FIPS-197" } else { "WRONG" }
    );

    let key = black_box([0x42u8; 32]);
    let nonce_a = black_box([0x00u8; 32]);
    let nonce_b = black_box([0xA5u8; 32]);
    let block64 = black_box([0x61u8; 64]);

    for cache in [false, true] {
        icache::set(cache);
        icache::reset_stats();
        rprintln!("");
        rprintln!("  flash cache {}:", if cache { "ON" } else { "OFF" });
        rprintln!("  {:<36}{:>9}{:>9}", "", "cycles", "us");
        let show = |name: &str, t: Tenths| {
            let c = t.0 / 10;
            rprintln!("  {:<36}{:>9}{:>9}", name, c, Tenths(c * 10 / 64));
        };

        show(
            "SHA-256, one 64-byte block",
            cycles.time(|| {
                let mut state = black_box([0x6a09_e667u32; 8]);
                crypto::sha256_block(&mut state, &block64);
                state
            }),
        );
        show("HMAC-SHA256 sign (nonce 00..)", cycles.time(|| crypto::hmac_sign(&key, &nonce_a)));
        show("HMAC-SHA256 sign (nonce A5..)", cycles.time(|| crypto::hmac_sign(&key, &nonce_b)));
        let prepared = crypto::prepare(&key);
        assert_eq!(crypto::hmac_sign_prepared(&prepared, &nonce_a), crypto::hmac_sign(&key, &nonce_a));
        show(
            "HMAC sign, key prepared once",
            cycles.time(|| crypto::hmac_sign_prepared(&prepared, &nonce_a)),
        );
        show(
            "AES-128 key setup (software)",
            cycles.time(|| aes::Aes128::new_from_slice(black_box(&crypto::FIPS_KEY)).unwrap()),
        );
        show(
            "AES-128 one block (software)",
            cycles.time(|| {
                let mut b = black_box(crypto::FIPS_PLAIN);
                crypto::aes_soft(&soft, &mut b);
                b
            }),
        );
        show(
            "AES-128 one block (ECB peripheral)",
            cycles.time(|| {
                let mut d = crypto::ecb::Data {
                    key: crypto::FIPS_KEY,
                    cleartext: black_box(crypto::FIPS_PLAIN),
                    ciphertext: [0; 16],
                };
                crypto::ecb::encrypt(&mut d);
                d.ciphertext
            }),
        );
        if cache {
            let (hits, misses) = icache::stats();
            rprintln!("  cache: {} hits, {} misses", hits, misses);
        }
    }
}
