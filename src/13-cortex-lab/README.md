# 13 – Cortex-M4 lab

Hands-on experiments with the Arm core inside the nRF52833.

## Level 0: the cycle counter

The DWT block's `CYCCNT` register (`0xE000_1004`) counts every CPU cycle
(64 MHz, so 1 cycle = 15.625 ns). Five more 8-bit DWT counters record where
the cycles went, and together they give an **instruction count**
(`src/events.rs`).

```rust
let cycles = Cycles::enable(&mut cp.DCB, &mut cp.DWT);
events::enable();

// cycles per copy of an instruction, e.g. "12.0"
let t = time_asm!(cycles, "udiv {q}, {n}, {d}", q = out(reg) _, n = in(reg) 100u32, d = in(reg) 10u32);

// cycles, instructions, stall cycles, folded instructions, per copy
let c = count_asm!("vdiv.f32 s0, s0, s1", out("s0") _, out("s1") _);

// cycles for one call of any Rust code
let t = cycles.time(|| black_box(a) * black_box(b));
```

### Run it

```sh
cd src/13-cortex-lab
cargo lab                      # = cargo embed --release --bin cycles (RTT window)
# or, plain text output:
probe-rs run --chip nRF52833_xxAA ../../target/thumbv7em-none-eabihf/release/cycles
```

See the machine code (the add variants have fixed names, see `src/arith.rs`):

```sh
llvm-objdump -d --triple=thumbv7em-none-eabihf \
  --disassemble-symbols=lab_add_plain,lab_add_checked,lab_add_saturating_i32 \
  ../../target/thumbv7em-none-eabihf/release/cycles
```

### How it measures, and the mistakes it took to get there

`count_asm!` (and `time_asm!`, built on it) run **32 copies** and **16
copies** of the instruction and divide the difference by 16. One `ldm` reads
all six counters *inside* the asm block, so the code around the 16-copy and
32-copy versions is identical except for the copies. Each problem below gave
believable but wrong numbers before it was fixed:

| Mistake | Symptom | Fix |
|---|---|---|
| Overhead measured by timing nothing | Every result 1 cycle too high | Two `ldr`s in a row overlap; anything in between breaks that. Use the difference method. |
| Counters read from Rust | `adds` = 0.5 cycles | The compiler arranged the two versions differently. Read the counters in asm with `ldm`. |
| Loop count known to the compiler | `add.w` = 1.7 even with the cache on | The 16-repeat loop was fully unrolled, so every repeat was new code, fetched from flash for the first time. Use `black_box(RUNS)`. |
| `.rept 16` in the asm | `out of range pc-relative fixup` | The compiler sizes an asm block by counting lines. Write the copies out. |

Remaining noise is about ±0.1 cycle per copy.

### What this board showed

Each instruction is run in copies:

- **chain:** each copy needs the previous result, so the row measures **latency**.
- **indep:** the copies don't depend on each other, so the row measures **throughput**.

| Observation | What it means |
|---|---|
| Every row: exactly **1.0 instruction** per copy. `udiv` = 1 instruction + 11 stall cycles; `vdiv` = 1 + 14 | The TRM's numbers are *time* (cycles), not instruction counts. |
| `udiv`: 2, 5, 9, 12 cycles depending on the numbers | The divider stops early. 2 and 12 are the manual's minimum and maximum. |
| `udiv 7 / 0` = 0, no fault | Divide by zero returns 0 unless `SCB.CCR.DIV_0_TRP` is set. |
| `vdiv.f32`: chain 15, indep 14, **with 10 `adds` in between still 14** | The divider runs in the background: integer work in its shadow is free, but it can't start a second divide until the first is done. |
| `vmul.f32`: chain 2.0, indep 1.0 | It can start one multiply per cycle, but the result takes 2 cycles. The TRM's "1" is the throughput. |
| Cache on: 32-bit instructions 1.0. Cache off: 1.2–1.6. 16-bit instructions: 1.0 either way | Without the cache, flash can't feed one 32-bit instruction per cycle. A 32-bit fetch holds two 16-bit instructions. |
| `asm::delay`: 7.0 cycles per loop with the cache off, 3.0 with it on | `subs` (1) + taken `bne` (2). With the cache off, each jump back refetches from flash. |
| Unaligned `ldr` = 3 vs 1–2 aligned | Split into two bus accesses. Allowed for `ldr`/`str`; `ldrd`/`ldm` would fault. |
| `ldr` then using the result = 3 cycles (1 counted as a memory stall) | Using a loaded value straight away waits for it. |
| `f64` multiply 130–190 cycles, and **110–250 depending on the value**. `f32`: 8 for every value | Software floating point (`compiler_builtins::__muldf3`, 239 instructions, only 4 of them multiplies) branches on special cases. Subnormals are slowest. The FPU takes the same time for every input. |
| `x / 10` = 7, `x / d` = 22, `x / 16` = 6 | Dividing by a known constant becomes a multiply by a "magic number" (`umull`), with no `udiv`. An unknown divisor needs a zero check plus `udiv`. |
| `ldr` stream rows vary between runs (1.0–2.2) | **Not explained yet.** Guess: the debugger reads the RTT buffer over the same bus while the loads run. |

### Rust's `+` vs `adds`

In **release** builds, `a + b` compiles to exactly one `add`, the same as
`wrapping_add` (the profile doesn't set `overflow-checks = true`). In
**debug** builds it becomes compare + branch to `panic_const_add_overflow`:

```text
release lab_add_plain:   add r0, r1
debug   lab_add_plain:   add r0, r1 ; cmp r0, r1 ; blo <panic_const_add_overflow>
                         (plus stack spills, because debug code isn't optimized)
```

| Variant | Release machine code |
|---|---|
| `a + b`, `a.wrapping_add(b)` | `add` |
| `a.checked_add(b)` | `add`, `cmp`, `it hs`, `movhs` (builds the `Option`) |
| `a.checked_add(b).expect(..)` | `adds`, `it lo`, `bxlo lr`, or a branch to the panic |
| `a.saturating_add(b)` (u32) | `adds`, `it hs`, `movhs #-1` |
| `i32::saturating_add` | **`qadd`**: one DSP instruction that saturates in hardware |

Timed through a function call, the difference is at most a few cycles out of
about 23 for the call itself. The check costs a handful of instructions,
not a slowdown of the add.

### Crypto: the authenticator's HMAC, and AES in software vs. hardware

The Cortex-M4 has **no crypto instructions** (SHA and AES instructions exist
on Armv8-A cores, not here). `src/crypto.rs` times the same `sha2`/`hmac`
versions the authenticator uses, and AES-128 both in software (the `aes`
crate) and on the nRF52's **ECB** peripheral. Both AES versions are checked
against the FIPS-197 test vector, and SHA-256 against FIPS 180-2.

| | cache OFF | cache ON |
|---|---|---|
| SHA-256, one 64-byte block | 3,079 cycles (48 µs) | 3,467 (54 µs) |
| HMAC-SHA256 `sign(key, nonce)` | 14,304 (224 µs) | 15,845 (248 µs) |
| AES-128 key setup, software | 7,331 | 6,463 |
| AES-128 one block, software | 4,599 (72 µs) | 4,360 (68 µs) |
| AES-128 one block, **ECB peripheral** | **567 (8.8 µs)** | **553** |

What this shows:

- **SHA-256 is straight-line code.** `compress256` is 2,296 instructions with
  no branches (all 64 rounds unrolled, 7 KB). 352 of them are `eor ... ror #n`:
  the barrel shifter rotates and XORs in one instruction. 3,079 cycles for
  2,296 instructions is about 1.3 cycles per instruction.
- **The flash cache makes SHA-256 *slower*** (+13 %). The 7 KB function is
  bigger than the cache, so the cache keeps throwing out code it will need
  again later in the same block, and a cache miss costs more than an
  uncached flash read. Small loops speed up with the cache on (see
  `asm::delay` above); big straight-line code can slow down.
- **HMAC = about 4.6 SHA-256 blocks.** HMAC hashes the padded key twice
  (inner and outer) plus the nonce and the inner hash, which is 4
  compressions plus bookkeeping. A login costs about 0.25 ms of CPU.
- **Same time for different nonces** (14,304 vs 14,305 cycles): SHA-256 has
  no branches or table lookups that depend on the data, so its timing
  doesn't reveal the key.
- **The ECB peripheral is about 8× faster** than software AES, including the
  CPU busy-waiting for it, and the CPU could do other work while it runs.
  Software AES also needs a 7,000-cycle key setup; the peripheral takes the
  key with every block.



### LEVEL 0 results 
== Level 0: the cycle counter ==                                                        
20:07:14.113: CPU clock 64 MHz, so 1 cycle = 15.625 ns                                  
20:07:14.113: each row: cycles per copy = (32 copies - 16 copies) / 16                  
20:07:14.113: udiv 7 / 0 = 0 (no fault, because SCB.CCR.DIV_0_TRP is off)               
20:07:14.113:                                                                           
20:07:14.113: -- flash cache OFF (state after reset) --                                 
20:07:14.113:   asm::delay(64000) took 192006 cycles = 3.0 cycles per loop              
20:07:14.113:   integer                                got   TRM                        
20:07:14.113:   nop                                    1.0   1 (may be dropped)         
20:07:14.113:   adds  x, x, #1          chain          1.0   1                          
20:07:14.113:   add.w x, x, #1 (32-bit) chain          1.5   1                          
20:07:14.113:   mul   x, x, y           chain          1.3   1                          
20:07:14.113:   umull lo, hi, a, b      indep          1.6   1                          
20:07:14.113:   clz   x, x              chain          1.6   1                          
20:07:14.113:   division (time depends on the numbers)   got   TRM                      
20:07:14.113:   udiv 100 / 10           indep          5.0   2..12                      
20:07:14.113:   udiv 0xFFFF_FFFF / 0xFFFF indep        9.0   2..12                      
20:07:14.113:   udiv 0xFFFF_FFFF / 3    indep         12.0   2..12                      
20:07:14.113:   udiv 7 / 0              indep          1.8   2..12                      
20:07:14.113:   memory                                 got   TRM                        
20:07:14.113:   ldr v, [ram]            indep          1.7   2, 1 when loads overlap    
20:07:14.113:   ldr v, [flash]          indep          2.1   2 + wait states            
20:07:14.113:   ldr v, [ram]; adds v    use result     3.1   2 + 1                      
20:07:14.113:   ldr v, [ram + 1] unaligned indep       3.0   split into 2 bus accesses  
20:07:14.113:   str v, [ram]            indep          1.1   1 (store buffer)           
20:07:14.113:   branches                               got   TRM                           
20:07:14.113:   b (taken, forward)                     2.7   1 + refill (1..3)             
20:07:14.113:   FPU (single precision only)            got   TRM                           
20:07:14.113:   vmul.f32 s0, s0, s1     chain          2.5   1                             
20:07:14.113:   vmul.f32 s2, s0, s1     indep          2.0   1                             
20:07:14.113:   vdiv.f32 s0, s0, s1     chain         15.0   14                            
20:07:14.113:   vdiv.f32 s2, s0, s1     indep         14.0   14 (divider not pipelined?)   
20:07:14.113:   vdiv.f32 s2 + 10 x adds  indep        14.0   14 if the adds hide inside    
20:07:14.113:   vdiv.f32 s0 + vmov r, s0 chain        16.0   14 + 1                        
20:07:14.113:   vsqrt.f32 s0, s0        chain         15.0   14                            
20:07:14.113:   Rust code (one call, incl. black_box)   got   TRM                          
20:07:14.113:   f32 a * b                             13.0   vmul.f32                      
20:07:14.113:   f64 a * b                            190.0   software __muldf3             
20:07:14.113:   f32 a / b                             23.0   vdiv.f32                      
20:07:14.113:   f64 a / b                            253.0   software __divdf3             
20:07:14.113:   u64 n / d                            199.0   software __udivmoddi4         
20:07:14.113: -- flash cache ON --                                                      
20:07:14.113:   asm::delay(64000) took 192006 cycles = 3.0 cycles per loop              
20:07:14.113:   integer                                got   TRM                        
20:07:14.113:   nop                                    1.0   1 (may be dropped)         
20:07:14.113:   adds  x, x, #1          chain          1.0   1                          
20:07:14.113:   add.w x, x, #1 (32-bit) chain          1.0   1                          
20:07:14.113:   mul   x, x, y           chain          0.9   1                          
20:07:14.113:   umull lo, hi, a, b      indep          1.0   1                          
20:07:14.113:   clz   x, x              chain          1.0   1                          
20:07:14.113:   division (time depends on the numbers)   got   TRM                      
20:07:14.113:   udiv 100 / 10           indep          5.0   2..12                      
20:07:14.113:   udiv 0xFFFF_FFFF / 0xFFFF indep        9.0   2..12                      
20:07:14.113:   udiv 0xFFFF_FFFF / 3    indep         12.0   2..12                      
20:07:14.113:   udiv 7 / 0              indep          2.0   2..12                      
20:07:14.113:   memory                                 got   TRM                        
20:07:14.113:   ldr v, [ram]            indep          1.5   2, 1 when loads overlap    
20:07:14.113:   ldr v, [flash]          indep          1.9   2 + wait states            
20:07:14.113:   ldr v, [ram]; adds v    use result     3.0   2 + 1                      
20:07:14.113:   ldr v, [ram + 1] unaligned indep       3.0   split into 2 bus accesses  
20:07:14.113:   str v, [ram]            indep          0.6   1 (store buffer)           
20:07:14.113:   branches                               got   TRM                        
20:07:14.113:   b (taken, forward)                     2.0   1 + refill (1..3)          
20:07:14.113:   FPU (single precision only)            got   TRM                        
20:07:14.113:   vmul.f32 s0, s0, s1     chain          2.0   1                          
20:07:14.113:   vmul.f32 s2, s0, s1     indep          1.6   1                          
20:07:14.113:   vdiv.f32 s0, s0, s1     chain         15.0   14                            
20:07:14.113:   vdiv.f32 s2, s0, s1     indep         14.0   14 (divider not pipelined?)   
20:07:14.172:   vdiv.f32 s2 + 10 x adds  indep        14.0   14 if the adds hide inside    
20:07:14.172:   vdiv.f32 s0 + vmov r, s0 chain        16.0   14 + 1                        
20:07:14.172:   vsqrt.f32 s0, s0        chain         15.0   14                            
20:07:14.172:   Rust code (one call, incl. black_box)   got   TRM                          
20:07:14.172:   f32 a * b                              9.0   vmul.f32                      
20:07:14.172:   f64 a * b                            177.0   software __muldf3             
20:07:14.172:   f32 a / b                             22.0   vdiv.f32                      
20:07:14.172:   f64 a / b                            212.0   software __divdf3             
20:07:14.172:   u64 n / d                            170.0   software __udivmoddi4         
20:07:14.172: cache during this run: 7372061 hits, 282342 misses                           
20:07:14.172:                                                                              
20:07:14.172: -- cycles vs instructions (DWT event counters, per copy) --                  
20:07:14.172:                                cycles instrs   CPI+   LSU+ folded            
20:07:14.172:   nop                             1.0    1.0    0.0    0.0    0.0            
20:07:14.172:   adds x, x, #1                   1.0    1.0    0.0    0.0    0.0         
20:07:14.172:   add.w x, x, #1 (32-bit)         0.9    0.9    0.0    0.0    0.0         
20:07:14.172:   mul x, x, y (chain)             1.0    1.0    0.0    0.0    0.0         
20:07:14.172:   umull lo, hi, a, b (indep)      0.9    0.9    0.0    0.0    0.0         
20:07:14.172:   clz x, x (chain)                1.0    1.0    0.0    0.0    0.0         
20:07:14.172:   vmul.f32 s0, s0, s1 (chain)     2.0    1.0    1.0    0.0    0.0         
20:07:14.245:   nop + adds (pair)               2.0    2.0    0.0    0.0    0.0         
20:07:14.245:   udiv 0xFFFF_FFFF / 3           12.0    1.0   11.0    0.0    0.0         
20:07:14.245:   ldr v, [ram] (stream)           1.9    1.0    0.0    0.9    0.0         
20:07:14.245:   ldr v, [ram]; adds v            3.0    2.0    0.0    1.0    0.0         
20:07:14.245:   b (taken, forward)              2.0    1.0    1.0    0.0    0.0         
20:07:14.245:   vdiv.f32 s0, s0, s1 (chain)    15.0    1.0   14.0    0.0    0.0         
20:07:14.245:                                                                           
20:07:14.245: -- does the time depend on the value? (one multiply, x 3.3) --            
20:07:14.245:   input                         f32 HW  f64 SW                            
20:07:14.245:   normal 1.1                       8.0   150.0                            
20:07:14.245:   zero                             8.0   124.0                            
20:07:14.245:   subnormal (tiny)                 8.0   246.0                            
20:07:14.245:   overflow (huge)                  8.0   136.0                            
20:07:14.245:   infinity                         8.0   123.0                            
20:07:14.245:   NaN                              8.0   107.0                            
20:07:14.245:   1.0 (exact)                      8.0   150.0                            
20:07:14.245:                                                                              
20:07:14.245: -- Rust adds: one call each, minus the call itself (disassembly: arith.rs) --
20:07:14.245:                                 no ovf  overflow                             
20:07:14.245:   call + return (subtracted)      23.0      23.0                             
20:07:14.245:   a + b (release)                  2.0       1.0                             
20:07:14.245:   a.wrapping_add(b)                5.0       4.0                             
20:07:14.245:   a.checked_add(b)                 9.0       8.0                             
20:07:14.245:   a.saturating_add(b)              3.0       2.0                             
20:07:14.245:   i32 saturating_add (qadd)        1.0       1.0                             
20:07:14.245:   a.checked_add(b).expect()        0.0    panics                             
20:07:14.245:                                                                              
20:07:14.245: -- division: constant vs. unknown divisor --                                 
20:07:14.245:   x / 10 (constant)                7.0   multiply by a magic number, no udiv 
20:07:14.245:   x / d (d = 10, unknown)         25.0   zero check + udiv                   
20:07:14.245:   x / 16 (power of two)            6.0   just a shift                        
20:07:14.245:                                                                              
20:07:14.245: done 

