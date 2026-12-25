# Performance plan

This plan follows PortQuarry 0.5.14. It covers scrolling and dragging in system apps on iPhones without JIT. The gains listed for each stage are estimates. Each stage ends with a measurement on the phones.

## Measurements

We sampled an iPhone 14 with iOS 17.3.1 running 0.5.14 in interpreter mode with Instruments. The script made six slow two-second drags in the Settings list with 60 Hz touches. During the drags the guest thread used 99% of one core, so the frame rate is limited by single-thread speed.

| Where the guest thread's time went | Share |
| --- | ---: |
| Interpreter core (`Cpu::run`, `Cpu::execute`, SIMD) | about 77% |
| Native pixel routines (span sampling and filling, `memmove`, edge setup) | about 17% |
| Runtime (system calls, Mach, scheduling) and the rest | about 6% |

- A frame took about 19.5 ms (51 fps). The host's main thread used 1.4% of a core.
- A frame runs about 1.34 million guest instructions. That is about 90 million instructions per second on the A15, or about 35 clock cycles per guest instruction.
- On a Mac, `drag-benchmark` with `--features profile` put 84% of those instructions in the guest's QuartzCore render server. UIKit, CoreFoundation and the Objective-C runtime together ran about 10%. No single loop stands out: the 200 hottest 256-byte ranges hold 80% of the instructions.
- On the same Mac the JIT cut a Settings frame from 12.1 ms to 6.6 ms of CPU time, so a faster execution engine shortens frames directly.
- The iPhone XR was measured after 0.5.15. A Settings frame there takes about 19.6 ms of CPU time, and the drag runs at 49 fps. [Measurements](compatibility.md#portquarry-0515-interpreter)

The largest groups of interpreted instructions in a Settings frame:

| Guest code | Share of instructions |
| --- | ---: |
| `CA::Render::Updater::prepare_layer` and its helpers | about 14% |
| Polygon pipeline: `CA::OGL::clip_primitives`, `SW::draw_polygon`, `SW::scan_convert`, `SW::scan_convert_thread`, `mix_vertex` | about 19% |
| `CA::OGL::emit_quad` family and `fill_pattern_rect` | about 11% |
| `CA::Shape` intersection, union and subtraction | about 6% |

## Stages

### 0. Measurement

- Record a breakdown for each frame in the diagnostics: guest instructions, time interpreting, time in native routines, and time waiting. `PQ_BENCHMARK=1` now records the guest thread's CPU time at every new frame, in `cpu` of `benchmark.json`.
- Record the time from a touch's timestamp to the frame that shows it on screen.
- Add an iPhone XR baseline, and compare every later stage with the same scripted drags.

### 1. Interpreter core

This is the main work, since the interpreter takes about 77% of a frame.

- **1a. Decode basic blocks.** Today every instruction is looked up in a 12.6 MB direct-mapped table that spends 24 bytes on every two bytes of code, and every instruction checks the budget, the break page, the code epoch and the stop flag. Store decoded blocks contiguously, check at block ends, compute flags lazily, and fuse compares with the branches that follow them. Estimated gain: 1.5 to 1.8 times.
  The first step shipped in 0.5.15: straight runs are decoded once and executed a run at a time, with the checks at the ends of a run. A Settings frame on the iPhone 14 fell from about 19.5 ms to 13.7 ms, and the drag rose from 51 to 58 fps. [Measurements](compatibility.md#portquarry-0515-interpreter)
  The rest shipped in 0.5.17. Each decoded instruction gets a handler picked at decode time, compares are fused with the conditional branches after them, and IT blocks no longer end a run. Decoded runs live in a ring with a hash table, which cut the instructions decoded again in a Settings drag about ninefold. Flags are still computed eagerly: they cost little once the handlers know which instructions set them. On a Mac the handlers ran a tight Thumb loop 1.8 times as fast; in the drags, with the native routines unchanged, a Settings frame on the iPhone 14 fell from about 12.2 ms to 10.7 ms. [Measurements](compatibility.md#portquarry-0517-interpreter-and-presentation)
- **1b. Threaded execution.** Dispatch with tail calls, keep guest registers in host registers, and use the host's NZCV flags for the guest's. Stable Rust does not guarantee tail calls, so the handlers need assembly or C with `musttail`. Estimated total gain: 2.5 to 3 times.
  Not started. It means a second implementation of every handler in assembly, kept in step with the Rust one, and the handlers of 0.5.17 already removed the dispatch through `Cpu::step` for most instructions. Handlers for the instructions that still go through `Cpu::step`, which `PQ_PROFILE_OPS=1` lists, come before threaded code.
- Check both against the CPU tests, `cpu/tools/shadow`, and a block-by-block comparison with the current interpreter.

### 2. Whole render server functions as native routines

- Replace everything below `CA::OGL::SWContext::draw_elements` with Rust: clipping, polygon setup and scan conversion.
- Replace the `CA::Shape` set operations.
- Replace the `emit_quad` family and `fill_pattern_rect`.
- Verify each with `PQ_NATIVE_CHECK=1`. Estimated gain: 25 to 30% fewer interpreted instructions.

The first part shipped in 0.5.16. On the iPhone XR it raised Settings scrolling from 48.8 to about 55 fps, and a frame's CPU time fell from about 19.6 to 17.5 ms. `draw_polygon` and `scan_convert` now run natively up to their calls of the next stage, and the guest makes those calls itself. The checker compares only the registers and memory that are live at that point. The quad emitter's translation path, the pattern tile loop, `mix_vertex`, and the `Bounds` and `Shape` rectangle helpers are native as well. On a Mac with the JIT off, a Settings frame fell from about 1.34 million to 1.04 million interpreted instructions and from about 8.6 ms to 7.6 ms of CPU time. A Home frame fell from about 0.87 million to 0.79 million instructions, with its time unchanged. 0.5.17 adds the clipper's vertex copies, about 34,000 interpreted instructions in a Settings frame. After 0.5.17, `scan_convert_thread`'s taking up of each new edge runs natively too, with the registers `floorf` leaves behind: a Settings frame on a Mac fell from about 979,000 to 934,000 interpreted instructions, and on the iPhone 14 from about 10.7 to 10.4 ms of CPU time. The same branch then made native `emit_quad_simple`, which handles quads that are scaled, turned or flipped, and the `CA::Shape` set operations. `Shape::intersect` and `shape_subtract` merge their rows natively, with their writes held back until they have finished; when the handle's buffer would have to grow, the guest does the whole operation. `ShapeHandle::finish`'s copy of a finished shape is native too. The allocation itself stays in the guest. Every new routine is checked with `PQ_NATIVE_CHECK=1`, which found no differences. Results:

- **Mac:** a Settings frame fell to about 883,000 interpreted instructions, from about 979,000 in 0.5.17.
- **iPhone 14 (interpreter):** alternating runs of 0.5.17 and the branch took 10.6 and 10.1 ms of CPU time per Settings frame, and 9.6 and 9.3 ms per Home frame. Frame rates were unchanged at 58.7 and 56.5 fps.
- **Pixel 6 (JIT, idle phone):** over three alternating rounds, the app used about 2.3% less CPU time for the same Settings scrolls (2,690 to 2,708 ticks, against 2,740 to 2,776). Home page swipes cost the same.

### 3. Pixels and a second core

- Vectorize span sampling and blending with NEON. Estimated gain: half of the 17% spent in pixel routines.
- Draw bands of scanlines on a second core. Running the app's thread beside the render thread would gain 10 to 15% at most, so it comes later.

Assessed for 0.5.17:
- The blending of whole spans (`Spans::draw`) is already vectorized by the compiler: its loops multiply four pixels at a time with NEON. Copied spans of unscaled layers, which are most sampled pixels in the drags, are `memcpy`s. Only bilinear sampling of scaled layers gathers texels one by one.
- On a Mac the scanline routines take about 2.3 ms of a 7 to 9 ms Settings frame, most of it per scanline and per call rather than per pixel. Their checks of the guest's arrays now read the page flags instead of probing memory.
- A second core is not worth it yet. The spans are short and drawn one scanline at a time between steps of guest code, so a band would have to be handed over and waited for many times a frame.

### 4. Presentation latency

This stage does not raise the frame rate. It can run alongside stage 1. Estimated gain: 20 to 30 ms less delay between the finger and the screen.

- Present from the guest's thread through a Metal layer. A frame now becomes a `CGImage`, crosses to the main thread and is set as `layer.contents`, which costs about one more display refresh.
- Fire the guest's vsync when a commit arrives and align it with the host's `CADisplayLink`. It is now a free-running 60 Hz timer, which adds 8 ms on average.
- Use the host's predicted touches while a finger moves.

0.5.17 fires the guest's vsync when a layer tree commit arrives and the next vsync is more than 2 ms away, at most once every 8 ms (`PQ_COMMIT_VSYNC=0` turns this off). On iOS the guest's thread sets each frame on a layer of its own and flushes the transaction (`PQ_DIRECT_PRESENT=0` leaves it to the main thread). A plain layer was enough; Metal was not needed. On the iPhone 14 the time from the start of a drag to the first frame that moves fell from about 64 to about 25 ms in the Settings list. The catch-up at the end of a drag stayed within the noise of the runs. Predicted touches were left out: a predicted position that overshoots can reverse the velocity the guest measures when the finger lifts, and the list then flings the wrong way.

### 5. Compositing on the GPU

Exploratory. Compositing on the host's GPU would remove the costs that stages 2 and 3 reduce. It is the largest change and carries the most compatibility risk, so it is assessed last.

Assessment after 0.5.17: not planned for now.
- The render server's software path (`CA::OGL::SWContext`) clips, scan-converts and fills every layer itself. Moving that to the GPU means answering the render server at the level of `CA::OGL::Context`: either the guest's own OpenGL ES context, which `runtime/src/gles.rs` would then run for the whole screen, or a new context in Rust that draws the render server's primitives with Metal or Vulkan.
- Either way about 20 to 30% of a Settings frame would go: the native pixel and scanline routines and the guest's polygon pipeline. The layer tree updates, `prepare_layer` and UIKit's drawing, the rest of the frame, stay in the interpreter.
- The risks are the render server's private state, filters and masks that would need their own shaders, readbacks for screenshots and the app switcher, and two GPU paths to keep alike on iOS and Android.
- Stages 1 to 3 have brought a Settings frame on the iPhone 14 to about 10.7 ms. The next gains with less risk are handlers for the remaining instructions and the remaining parts of stage 2.

## Expected results

The iPhone XR needs a Settings frame of about 14 ms or less for a steady 60 fps, about 30% less than in 0.5.15.

| After | iPhone 14, Settings frame |
| --- | --- |
| 0.5.14 | 19.5 ms, measured |
| Stage 1a, first step | 13.7 ms, measured |
| Stage 1a, complete, and stage 2 in part | 10.7 ms, measured in 0.5.17 |
| Stage 1b | about 9.5 ms |
| Stages 2 and 3 | about 6 to 7 ms |
| Stage 4 | unchanged, with 20 to 30 ms less delay |

## Direct dispatch and fused branches

The block interpreter used to call every decoded handler through a function pointer. The
interpreter now stores a one-byte `Action` in each decoded instruction, and the
run loop executes it through one switch. The decoded record fell from 40 to 28 bytes and an
indirect call per interpreted instruction disappeared. Flag-setting immediate and register forms
of `movs`, `adds` and `subs` also fuse with the conditional branch after them. Their dedicated
handlers stay out of line so that the common loop does not grow. Plain register forms of `ands`,
`eors`, `orrs`, `bics`, `mvns`, `tst` and `teq`, and moves shifted by an immediate or register, go
through dedicated `Data` dispatch instead of the general data-processing path. They fuse with a
following branch in the same way.

On a Windows x86-64 host (Rust 1.101, release build, median of five processes, each the best of
five runs), the CPU crate's synthetic loops changed as follows. These are interpreter microbenchmark
results, not phone measurements:

| Loop | Before | After | Change |
| --- | ---: | ---: | ---: |
| `interpreter-speed`: loads, arithmetic, compare and branch | 568.4 M instructions/s | 613.7 M instructions/s | +8.0% |
| `interpreter-speed-flags`: flag-setting register arithmetic and moves | 465.6 M instructions/s | 565.9 M instructions/s | +21.5% |
| `interpreter-speed-logic`: flag-setting logic and immediate shifts | 311.4 M instructions/s | 378.8 M instructions/s | +21.6% |

A same-runner A/B build of `drag-benchmark` on an Intel Mac with JIT off gave these second-round
(warm) times, in host CPU time per guest frame:

| Drag | Before | After | Time reduction |
| --- | ---: | ---: | ---: |
| Home | 18.14 ms | 17.97 ms | +0.9% |
| Settings | 29.16 ms | 26.11 ms | +10.5% |

Each run started from a fresh guest data volume; the first (cold) round was left out because
the host's first run was clearly slower for both builds. The warm round ran the baseline first,
so the Settings gain may include a small order effect. The A/B was on Intel macOS, not on an
iPhone. In the Settings profile, `LoadWord` (12.8%), `Generic` (8.4%), `Data` (8.0%) and `MovReg`
(7.9%) remain the largest individual actions; the action counts also show that the new
flag-register handlers only run for about 0.4% of the Settings instructions.

The CPU tests pass, including 999 generated Thumb programs comparing whole runs with single
steps, and the crate checks for `aarch64-apple-ios` with and without the JIT feature. There is no
iPhone measurement of this change yet.

The next steps, in order:

1. On the iPhone 13 Pro, first check whether the fps badge says `JIT`. The JIT remains several
   times faster than the interpreter; Gnoix's built-in JIT and StikDebug's `universal.js` are the
   two ways to get it on iOS. The interpreter results above only matter when JIT is unavailable.
2. Use the profile build's action counts to pick the remaining `Dp` forms worth specializing, such
   as register-shifted operands and the carry-taking arithmetic modes that still use `Data`.
3. Recheck the on-device frame time before considering a second guest core or GPU compositing.
   The guest still runs at 60 Hz; raising the host pacing above 60 Hz would not speed its
   animations.
