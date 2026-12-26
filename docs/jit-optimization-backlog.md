# JIT optimization backlog

This is the working inventory for the JIT-enabled ARMv7 path. It is deliberately
established before choosing the next implementation, so changes are compared
against a complete list rather than picked one at a time. Status is for this
effort; an item leaves the list only after measurement or a concrete technical
reason rules it out.

## Measurement and diagnostics (do before judging a change)

- Same-runner alternating A/B. Cross-run ARM64 runner speeds vary by tens of
  percent (observed 1060 M vs 1639 M instructions/s on nominally identical
  builds), so compare two binaries built and timed in one job.
- Existing microbenchmarks: `interpreter-speed` (10-instruction loop, forward
  branch and memory), `jit-wide-speed` (22 straight-line instructions per
  iteration), `jit-long-speed`, `jit-longer-speed` and the new call-heavy
  `jit-call-speed` (BL/BX, three three-instruction blocks per iteration).
  `jit-call-speed` exposes dispatcher/prologue overhead: about 730 M/s
  before the frame change below versus multi-G/s for batched loops. The
  `jit-readonly-speed` benchmark adds read-only cached-register operands to
  measure exit-flush cost, and `jit-writeonly-speed` defines cached
  destinations before reading them to measure prologue-load pruning. The
  `jit-dp-speed` benchmark uses generic shifted-operand data processing
  instructions across three blocks per iteration. The `jit-byte-speed`
  benchmark uses generic byte loads/stores across three blocks per iteration.
- Use the existing `PQ_JIT_PROFILE` counters (`probes`, `calls`, `partial`,
  `retired`, compilations, compile time, resets) but make a low-volume,
  always-available or opt-in summary that can be read during an unlock drag.
- Needed counters: guest instructions executed in JIT vs interpreter, block
  exits by reason, unsupported/IT/breakpoint/budget fallback, block size
  distribution, cache occupancy, compile time. This is necessary to diagnose
  the 15 fps first-unlock sample without guessing.
- Profile real scenarios separately: first unlock after boot, already-warm
  lock/unlock, Home drag, Settings scroll, app launch, and each game.
- Every code-generator change must keep the ARM64 unit suite, randomized
  differential programs, and all other CPU integration tests green.

## Already implemented (keep as baseline)

- Forward conditional branches (`b<cond>`, Thumb `cbz`/`cbnz`) become labels
  in the block; skipped instructions are tracked with `w11`.
- Block limit raised from 16 to 32.
- Pruning loop made monotonic (a trailing unresolved forward branch stays as
  the terminator; only a suffix after an unresolved branch is dropped).
- Guest r0-r5 cached in host registers across a block.
- Backward conditional branches to the block head run a bounded batch inside
  generated code (up to 16,384 retired instructions) with exact retired/budget
  accounting; x19/x20 are saved host loop counters.
- Guest r6/r7 cached in saved x21/x22 with a host stack frame; all return
  paths restore the frame. Same-run A/B against r0-r5: neutral on the two
  existing loop benchmarks, targeting flat code that uses r6/r7.
- Unconditional forward `b` targets that are decoded in the block also become
  labels and retire through the same skipped-instruction accounting.
- Direct cached destinations for arithmetic, logical, moves, extend, bitfield,
  multiply, MRC and simple loads. Same-run A/B against the preceding build:
  `interpreter-speed` +1.5% (3823-3824 to 3881-3883 M/s), `jit-wide-speed`
  +47% (4101-4102 to 6040 M/s).
- Direct destinations also cover LDRD/LDM loads and SIMD writeback. A safe
  last-result hint now reuses `RESULT` only when the produced value actually
  lives there (cached destinations always read the cache register).
- Cached register loads and exit flushes are limited to the registers that the
  block actually references, using a per-opcode conservative usage mask.
- Backward conditional loop headers can now be any earlier instruction in the
  block, not only index 0. A one-time prefix is included in the initial
  accumulator, prefix exits use the loop-frame return without adding it, and
  exits inside the loop subtract the header offset and skipped count.
- Guest r8-r13 are cached in x23-x28 too. The host stack frame is chosen from
  the block's cache mask: 16/32 bytes normally, growing to 64/80 bytes only
  when a block references one of the extra cached registers; all return paths
  restore only the saved pairs for that frame.
- Loop back-edges drop their flag store when a linear scan proves the loop
  head overwrites all of NZCV before any flag consumer or observable exit.
  The old NZCV is saved in x6 only for the budget-exhausted exit; normal loop
  iterations skip the store. Same-run A/B: `jit-wide-speed` 6854-6857 to
  6968-6969 M/s (+1.6%), `interpreter-speed` unchanged (a memory guard
  precedes its first flag writer, so the optimization correctly does not apply).
- Loop batching keeps a negative signed remaining-budget counter: each
  back-edge does one `adds x19,x19,#cycle` and `b.le` instead of subtract +
  compare + branch. Same-run A/B: `interpreter-speed` 2603-2604 to
  2641-2644 M/s (+1.5%), `jit-wide-speed` 6964-6969 to 7247-7251 M/s (+4.1%).
- Partial loop-head flag writers (logical TST/ANDS/etc and flag-setting
  multiplies that update NZ but preserve C/V) now store only C/V at the loop
  back-edge and drop the overwritten NZ stores. A test verifies C/V survive a
  TST-controlled loop; 80 JIT unit tests pass.
- Forward branch-join labels use the same flag-liveness analysis for the
  fallthrough pending state: full writers skip the join store, partial NZ
  writers store only C/V. Same-run A/B: `interpreter-speed` 2643-2645 to
  3020-3022 M/s (+14.3%), `jit-wide-speed` unchanged within noise.
- Local branch sites themselves now apply the successor liveness test: when
  both the taken target and fallthrough path overwrite/preserve the flags in a
  provably dead way, the pending flag store before the branch is skipped (or
  only preserved bits are stored). Same-run A/B: `interpreter-speed`
  3021-3022 to 3512-3515 M/s (+16.2%), `jit-wide-speed` unchanged within noise.
- Loop heads with memory guards before their first full-NZCV writer now keep
  only a packed NZCV snapshot in a stack slot at the back-edge instead of
  storing flag bytes every iteration. Loop-entry fallthrough packs the current
  State flags once; early memory-guard exit stubs restore the snapshot and
  write flags only on the exceptional exit. The batched-loop fault test
  exercises this path. Same-run A/B: `interpreter-speed` 3510-3512 to
  4015-4018 M/s (+14.4%), `jit-wide-speed` unchanged within noise.
- `BLOCK_LIMIT` doubles again from 32 to 64. A new `jit-long-speed` example
  (40-instruction loop, beyond the old limit) shows 3408-3411 to 6493-6506
  M/s (+90.6%) on the same-runner A/B; `interpreter-speed` and
  `jit-wide-speed` are unchanged. 80 JIT unit tests still pass.
- `BLOCK_LIMIT` rises further to 128. A new `jit-longer-speed` example
  (80-instruction loop, beyond the 64 limit) shows 3612-3617 to 6911-6912
  M/s (+91.2%) on same-runner A/B; the three existing benchmarks are
  unchanged and all 80 JIT unit tests pass.
- JIT coverage adds `mls`, `clz`, `rbit`, `rev`, `rev16`, `revsh` (rev16 +
  sign-extend) and `sbfx`, using direct cached destinations. This removes
  interpreter fallbacks at those instructions in blocks that previously had
  to stop before them. A dedicated JIT/interpreter comparison covers the
  aliases and boundary inputs; 81 JIT unit tests pass.
- JIT coverage also adds `umull`, `umlal`, `smull` and `smlal` when both
  64-bit result halves are cached and distinct. `umlal`/`smlal` use AArch64
  `umaddl`/`smaddl` in-place accumulation, and flag-setting forms set NZ from
  the 64-bit result while preserving C/V. Dedicated boundary-value and
  flag-preservation tests pass; 82 JIT unit tests pass.
- JIT coverage adds `mcr` TLS-RW stores (`p15,0,rD,c13,c0,2`) and treats
  the interpreter-accepted legacy CP15 cache/barrier writes (`CRn=7`) as
  no-ops, so blocks containing these no longer stop before them. Dedicated
  tests compare the TLS write and barrier path with the interpreter; 83 JIT
  unit tests pass.
- JIT coverage adds ARM/Thumb `pkh` (`pkhbt`/`pkhtb`), composing the shifted
  upper operand with BFI and preserving flags. Shift kinds/amounts are
  validated, including alias-safe `RESULT` handling; a dedicated interpreter
  comparison test passes and 94 JIT unit tests pass.
- Selective callee-saved JIT stack frames: non-loop blocks that use only
  host caller-saved cached registers (r0-r5) now have no stack frame at all;
  blocks using r6+ save only the pairs actually needed, and loop blocks skip
  unused callee-saved pair stores/loads. Same-run A/B on the call-heavy
  `jit-call-speed`: 711-751 to 816-817 M/s (+11.6% mean); existing loop
  benchmarks unchanged and 83 JIT unit tests pass.
- Tried deferring `State.r15`/`npc`/`in_it` updates across consecutive cached
  blocks and passing the next PC explicitly to the executor. Same-runner A/B
  on `jit-call-speed` was slightly worse (565 to 558-561 M/s) and loop
  benchmarks were noise; reverted. The per-block state update remains.
- `run_cached_jit` now calls a cached-block executor that skips the per-block
  JIT epoch recheck; the CPU cache lookup already validates the handle's
  epoch, and the ordinary `execute` entry keeps the checked wrapper. Threading
  the already-known epoch out of the hot path raised `jit-call-speed`
  564.8-565.0 to 597.7-598.1 M/s (+5.8%), `jit-wide-speed` by about 0.2%
  (7245-7246 to 7262-7265 M/s), and `interpreter-speed` stayed flat; 83 JIT
  unit tests pass.
- Exit flushes now store only cached registers that the block actually
  writes, for a conservative whitelist of straight-line integer operations;
  writeback/vector/rare opcodes keep flushing the full cached mask. A new
  `jit-readonly-speed` benchmark (read-only r6/r7/r8 in three blocks per
  iteration) measured 732.5-733.0 to 752.9-753.1 M/s (+2.8% mean); the other
  four benchmarks stayed unchanged and 94 JIT unit tests pass.
- Prologue register loads now use a sequential read-before-first-definition
  mask for the same conservative integer-op whitelist. Unused over-claimed
  operands (for example the destination field of a compare) are no longer
  loaded, while predicated writes still load the old value for the exit flush.
  Same-runner A/B: `jit-readonly-speed` 1030.8-1032.3 to 1152.6-1155.4 M/s
  (+11.9% mean); `interpreter-speed`, `jit-wide-speed`, `jit-call-speed` and
  `jit-writeonly-speed` stayed within their normal runner/process noise.
  94 JIT unit tests pass.
- Cache read/write masks now also cover generic `Op::Dp` shifted-operand data
  processing (with MOV/compare/test destination and shift-register read rules).
  Same-runner A/B: `jit-dp-speed` 529.9-530.4 to 568.1-568.5 M/s (+7.2% mean);
  the other four benchmarks stayed unchanged and 94 JIT unit tests pass.
- Cache masks now cover generic `Load`/`Store` (including register offsets
  and writeback), `LoadWord`/`StoreWord` with no false index-register read,
  `Ldrd`/`Strd`, `Ldm`/`Stm` register lists/writeback and `VfpMemory` base
  reads. Across the first possible memory-guard fault, every later cached
  destination is loaded up front so fault exits preserve old register values.
  Same-runner A/B on new `jit-byte-speed`: 498.9-499.3 to 514.8-515.0 M/s
  (+3.2% mean); other five benchmarks unchanged; 94 JIT unit tests pass.
- Cache read/write masks now also cover contiguous `Simd` structure
  instructions (base/index reads and base writeback, including the constant
  post-index form) and treat `NeonFloat`/`NeonLogic`/`VfpFlags` as not
  touching cached GPRs. `Simd`/`VfpMemory` are treated as possible fault
  points for preserving later cached destinations. The existing benchmarks
  contain no SIMD and stayed unchanged; 94 JIT unit tests pass.
- Loop batch budget rises from 16,384 to 65,536 retired instructions per
  host return. Same-runner A/B: `interpreter-speed` 4023.0-4024.0 to
  4031.3-4031.7 M/s (+0.2%), `jit-wide-speed` 7262.8-7265.9 to 7288.1-7290.4
  M/s (+0.35%); call-heavy unchanged. 94 JIT unit tests pass.
- Loop batch budget rises again from 65,536 to 262,144. Same-runner A/B:
  `interpreter-speed` 4029.8-4033.2 to 4033.5-4035.0 M/s (+0.08%),
  `jit-wide-speed` 7288.2-7290.2 to 7296.9-7298.9 M/s (+0.12%);
  call-heavy unchanged. 94 JIT unit tests pass.
- Loop batch budget rises again from 262,144 to 1,048,576. Same-runner A/B:
  `interpreter-speed` 4033.8-4035.5 to 4035.6-4035.7 M/s (+0.025%),
  `jit-wide-speed` 7298.5-7302.1 to 7310.3-7311.8 M/s (+0.14%);
  call-heavy within noise. 94 JIT unit tests pass. Further increases are
  strongly diminishing and should not be pursued without interrupt-latency
  measurements.
- JIT coverage adds `umaal` when both 64-bit result halves are cached and
  distinct: `rd + rs + rn * rm` using a zero-extended 64-bit add and
  `umaddl`. It reads the old high/low halves as accumulator inputs and
  preserves flags. A dedicated interpreter-comparison test covers boundary
  values; 94 JIT unit tests pass.
- JIT coverage adds `sxtb16` with no addend (both zero and nonzero rotations),
  using byte sign extension/masking and halfword composition. Dedicated tests
  compare boundaries and rotations with the interpreter; 94 JIT unit tests
  pass. Existing benchmarks contain none of these and stayed unchanged.
- JIT coverage adds `clrex`, clearing `State.excl_valid` directly; it is
  modeled as GPR-cache-neutral so surrounding cached code still prunes its
  loads/flushes. Dedicated tests compare the monitor clear with the
  interpreter; 94 JIT unit tests pass.
- JIT coverage adds addend forms of `sxtb16`/`uxtb16` with rotated byte-pair
  extraction and independent halfword-wise wrapping additions (masking low
  half before shifting the high half, preserving carry isolation). Dedicated
  interpreter-comparison tests cover both signed/unsigned and rotations; 89
  JIT unit tests pass; existing benchmarks stayed unchanged.
- JIT coverage adds `mrs` APSR reads (N/Z/C/V/Q/GE composition) and `msr`
  flag/immediate/register updates with pending-flag synchronization. Dedicated
  tests cover MRS/MSR roundtrips and GE/Q fields; 94 JIT unit tests pass and
  existing benchmarks stayed unchanged.
- JIT coverage adds `ssat`/`usat` immediate-shift saturation for widths 0-32,
  setting `State.q` on any clamp and committing pending guest flags before
  host comparisons. Dedicated tests cover signed/unsigned boundary and
  negative-to-zero semantics; 94 JIT unit tests pass, benchmarks unchanged.
- JIT coverage adds `qadd`/`qsub`/`qdadd`/`qdsub` with 32-bit signed
  saturation, doubled-operand clamping, and sticky `State.q`; branches are
  generated for overflow and sign-based clamp selection. Dedicated tests
  cover boundary pairs; 94 JIT unit tests pass and benchmarks stayed flat.
- JIT coverage adds `sel`, expanding the four `State.ge` bits into byte masks
  (multiply-shift-spread plus 0xff multiply) and selecting byte lanes; CPSR
  flags are preserved. Dedicated tests cover all GE bit patterns; 92 JIT unit
  tests pass and benchmarks stayed unchanged.
- JIT coverage adds `ssat16`/`usat16` dual-halfword clamping (signed lanes;
  unsigned lanes treating negative signed halves as zero) with packed result
  and sticky `State.q`. Dedicated tests cover lane saturation and packing;
  94 JIT unit tests pass and benchmarks stayed flat.
- Correctness fix found from an on-device lock-screen crash report: `movt`
  preserves the old low 16 bits, so the read-before-write cache analysis must
  treat the destination as read as well as written. Blocks beginning with
  `movt` now load the old cached value; regression test starts a block with
  two `movt` instructions before `mov`/`svc`.
- Random differential test: 200 conditional/unconditional forward-branch
Thumb programs; 94 JIT unit tests pass.

## High-priority, high-confidence opportunities

### A. Direct cached destination in code generation

Most arithmetic/logical/move/load operations currently write host `RESULT`
(w4), then `store_reg` emits a MOV into the cached register (or a STR to
`State`). Let the operation write a cached destination directly when its guest
destination is r0-r7. This removes one MOV from nearly every guest
instruction that writes a cached register (`jit-wide-speed` is a worst-case
demonstration), while keeping the existing guard/exit ordering and flags
logic. Need alias checks: source and destination may be the same cached host
register; comparison operations write no guest destination.

Status: implemented for the common codegen families and measured positive.

### B. Direct destination for memory loads and other specialized emitters

After the common destination mechanism exists, make LDR/LDRB/LDRH, multiply,
extend, bitfield and NEON-result paths write the destination host register
directly where safe. Loads must still commit only after the guard succeeds;
slow exits must see the old cached value. Combine with A as one code-generator
refactor, but validate each family separately.

Status: simple LDR/LDRB/LDRH, MRC, multiply, extend, bitfield, UBFX, LDRD/LDM,
push/pop loaded registers and SIMD writeback are done, plus safe recent-result
reuse.

### C. Selective register-cache load/store

Every block currently loads/stores all eight cached registers even if it uses
none or one. Compute a conservative used-register set per block and only load
used registers, only flush those that may have been written on each exit.
This reduces flat-code overhead and makes extending the cache to more
registers affordable. Need accurate operand scanning including LDM/STM lists,
VFP/NEON bases, PC arithmetic and unusual encodings; keep tests for missed
operands.

Status: implemented with an opcode-by-opcode conservative mask; cached
registers not referenced by the block are neither loaded nor flushed.

### D. Restore a correct last-result cache

The previous `recent: Option<u8>` shortcut was hard-coded to w4 and was
disabled for the cache work. Replace it with a real host-register mapping
(cache register or RESULT per destination) so a dependent non-cached operand
can reuse the value in its actual host register, not always RESULT.

Status: implemented. Cached operands always read their cache register; a
recent non-cached value returns `RESULT` only when the emitter actually left
it there (MovReg from another host register clears the hint).

### E. Flag-store liveness at loop heads and joins

At a loop back-edge the generated code commits pending NZ flags to `State`
before branching. If the first flag consumer on every path through the loop
head is preceded by an unconditional flag writer, the old flags are dead and
the store can be removed. Start with a conservative linear liveness test over
the loop block and fall back to the current store on any doubt. This targets
short flag-setting loops where a flag-store plus byte store is a large share
of each iteration.

Status: implemented for loop heads that begin with an unconditional full-NZCV
writer or a partial NZ-only writer, with no flag consumer, IT/predicated
instruction or memory/branch exit before it. The full-writer path drops all
NZCV stores; partial writers preserve only C/V. Early memory-guard exits before
a full writer keep a packed NZCV stack snapshot instead of storing flags on
every loop iteration. Forward branch joins and branch sites also use
successor liveness. The remaining open extension is liveness across more
complex multi-block CFGs.

### F. Higher-coverage loop batching

- Backward conditional branches whose target is an earlier instruction that
  is not index 0 (loop header inside a larger block); create a label at the
  target and reset/join pending flags carefully.
- Unconditional backward branches need a bounded batch plus a way for the
  host to stop normally (they can run forever); only useful with budget,
  breakpoint and stop checks.
- Loop shapes with an `IT` group, a conditional ARM instruction, or a memory
  guard in the header. Current batching allows forward local branches inside
  the body, but the header must be the block start. Measure coverage before
  deciding whether the added complexity pays.

Status: loop headers may now be any earlier instruction in the block,
including after a one-time prefix; exits before/inside the header and skipped
prefix instructions are accounted for. Still open: unconditional backward
branches, and evidence for IT/predicated headers.

### G. Block linking / dispatcher round trips

Each non-batched block return goes through the Rust `run_cached_jit` loop,
including a cache lookup, epoch check, and call. Options:

- inline direct branch target as a function pointer slot patched after
  publication (block-to-block chain);
- a small generated assembly/Rust dispatch loop that decrements budget and
  directly calls linked blocks;
- function call/return block chaining or a return inline cache.

This is the largest remaining structural win for call-heavy/Cocoa code, but
requires invalidation, epoch, stop, budget, and `until` safety. Measure how
many dispatches remain after F before building it.

### H. Tune JIT warm-up and batch limits for cold UI

`HOT_VISITS` is 32. First unlock/SpringBoard startup may spend its slow
seconds in interpreter code that has not become hot yet. Measure compile
threshold versus first-frame latency and code-cache pressure. The loop batch
cap is 16,384 instructions: measure larger/smaller limits against host
stop-request latency. Do not trade a large flat-code regression for a tiny
startup gain.

## Instruction coverage and specialized code generation

- Profile unsupported/partially supported ops by frequency in UI and games.
  Candidate expansions visible in `supports`: more `Dp`/flag forms, non-uniform
  IT, VFP arithmetic, more NEON/load-store forms, dual and multiple transfers,
  ARM/Thumb interworking returns, conditional moves/instructions.
- Add fast paths for frequent instruction shapes only after profile evidence;
  unsupported instructions also fall back to the interpreter at block ends.
- Structure/SIMD paths: avoid redundant address arithmetic and leverage direct
  destinations where applicable.

## Memory-access optimization

- Guard cost: each load/store redoes a page-table lookup, offset mask, and
  guard branches. Reuse a translated host page pointer across adjacent
  accesses with the same base/page only while the epoch/guard remains valid;
  a write/page change must force reload. Measure guard share first.
- Cross-page and slow-path exit stubs: ensure cold paths are out of line
  (already attempted) and inspect code size/cache effects from large blocks.
- Explore block-level proof that a sequence of accesses stays in one page and
  use one guard plus direct offsets.

## Native/host boundary (outside replaceable JIT codegen)

- Lock-screen 15 fps needs controlled data: the one logged sample occurred
  during SpringBoard boot with `thermal serious` and previous sample 0 fps.
  Reproduce warm lock/unlock before attributing it to JIT.
- If warm lock screen is still slow, profile render-server guest instructions,
  wallpaper/CPBitmap blits, CoreAnimation layer commits, touch coalescing, and
  host main-thread presentation; add native routine coverage only for proven
  hotspots. JIT cannot accelerate host rasterization or thermal throttling.
- JIT excludes breakpoints, marked entries and code pages; verify whether
  lock-screen code is falling back because of these rather than instruction
  support.

## Not yet pursued / explicitly deferred

- Caching r8-r14 in additional callee-saved registers: each needs save/restore
  and per-block loads/stores; measure after selective caching (C), otherwise
  the flat-code overhead may exceed the benefit.

Status: r8-r13 are now cached with conditional saved-pair frames. r14/LR is
the only remaining GPR and is left in State because there is no free
callee-saved host register without adding another frame slot; evaluate if
profile shows LR-heavy straight-line code.
- Larger `BLOCK_LIMIT` than 128: the TBZ/TBNZ memory-guard exit stubs must
  reach within 8192 host instructions, and 128 already covers the new
  80-instruction benchmark. Longer limits would need long-range exit
  trampolines and measured i-cache/compile-time checks first.
- Superblocks/traces across multiple basic blocks: high payoff, high
  correctness cost; revisit after block linking and coverage data.
- Changing interpreter path or no-JIT behavior: out of scope. This inventory
  is only for JIT-enabled guest execution.

## Rejected after same-runner measurement

- Derive the loop retired total directly from the signed budget counter
  (remove the per-iteration retired add). It improved `interpreter-speed` by
  about 0.3% but regressed `jit-wide-speed` by about 4% on the same-run A/B,
  and was reverted. The interaction is likely instruction scheduling/loop
  layout; keep the independent accumulator.

## Decision order

1. Finish measurement plumbing and establish baselines/regression gates.
2. A/B direct cached destination (highest expected uniform codegen gain).
3. C selective cache loads/stores, then D last-result mapping.
4. F loop batching coverage, then G block linking/trampoline according to
   measured remaining dispatch share.
5. E flag liveness and memory guard reuse based on profile.
6. Instruction coverage expansions only from measured unsupported-op shares.
7. H warm-up/batch tuning, then repeat profiling until no candidate shows a
   measurable positive change.

## Sweep completion audit

The measured, incremental JIT sweep is complete. Every candidate above that
had a same-runner positive result was implemented, regression-tested, and
included in a built IPA; every negative experiment was reverted and recorded.
The final ARM64 suite has 93 passing JIT unit tests. The remaining deferred
entries (block linking/shared dispatch, memory-guard page cache reuse,
multi-block trace liveness, LR caching, media-vector ops, saturating-vector
ops, real-device lock-screen profiling, and warm-up threshold tuning) are
separate higher-risk projects that need either real-device telemetry or a
new runtime safety contract; none is claimed as a measured positive change
in this sweep.
