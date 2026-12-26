# ARMv7 Interpreter

`cpu/` is a Rust interpreter for ARMv7-A user-mode code. It executes ARM and Thumb-2 instructions, including VFP and NEON instructions. When the guest executes `svc`, the interpreter returns control to the Rust Darwin compatibility layer in `runtime/` for system call handling. The iOS and Android builds share this implementation.

## Tests

```sh
make cpu-test
make test
make rust-settings-touch-smoke FIRMWARE_ROOT=/path/to/10A403/mount
```

`make test` runs the Rust tests for the CPU, Darwin runtime, and mobile library, along with ARM ABI and workqueue probes. Firmware tests use the stock iOS 6.0 firmware for the GSM iPhone 4 (10A403).

## Native routines

`cpu/src/native.rs` implements several common QuartzCore compositing pixel loops. `cpu/src/quad.rs`, `cpu/src/polygon.rs` and `cpu/src/bounds.rs` implement the render server's quad emission, part of its polygon setup, and its rectangle helpers. After checking the firmware version, the runtime registers these routines at their corresponding guest addresses. The interpreter calls the Rust implementation when it reaches one of those addresses. The original firmware drawing code still renders the guest windows and app UI. [Home Screen and frame delivery on both platforms](compatibility.md#portquarry-023-performance-retest)

`drag-benchmark` drags the Home pages and the Settings list on a Mac and prints the CPU time for each frame:

```sh
cargo run --locked --release --manifest-path mobile/Cargo.toml --example drag-benchmark \
  --features bitmap-accel,android-jit -- FIRMWARE_ROOT OUTPUT_DIRECTORY
```

- `PQ_JIT=0` turns the JIT off on a Mac, which matches a regular launch on iOS.
- `--features bitmap-accel,android-jit,profile` also writes how often each guest instruction ran and how long each native routine took.
- `PQ_NATIVE_CHECK=1` runs every native routine and the guest code it replaces from the same state, and compares registers, flags, and memory. A routine that stops before one of the guest's calls compares only the registers and memory that are live there. The last lines count the calls that differed. This takes several minutes.

With the JIT off, the interpreter decodes a straight run of instructions once and executes the whole run before it checks the budget, breakpoints and stop requests again. A run ends after 32 instructions, at an unconditional branch, call or `ldm` that loads the PC, and before any address with a breakpoint or native routine.

- `cpu/src/fast.rs` picks a handler for each decoded instruction. The common moves, arithmetic, compares, logical operations, loads and stores of every width, literals, `ldm`/`stm` without the PC, branches, VFP and NEON instructions get handlers of their own. The rest go through `Cpu::step`. A compare followed by a conditional branch runs as one handler. Moves, additions, subtractions, loads and stores in an IT block get handlers with the block's condition built in.
- Decoded runs live in a ring of instructions with a hash table keyed by address, so old runs give way to new ones instead of the whole cache being dropped.
- `cpu/tests/fast_paths.rs` runs random Thumb programs, with IT blocks, branches and faults, as whole runs and one instruction at a time, and compares the results.
- With the `profile` feature, `PQ_PROFILE_OPS=1` also counts the forms of the instructions left to `Cpu::step`.

[Performance plan](performance-plan.md) lists the measured costs of a frame without JIT and the planned work.

## ARM64 JIT

```sh
make android-apk
PQ_ANDROID_JIT=0 make android-apk # Interpreter-only comparison build
```

Android arm64 builds compile frequently executed blocks of guest ARM and Thumb integer and memory instructions to AArch64 by default. The interpreter handles system calls, unsupported instructions, memory faults, and breakpoints. Each block retires at most 16 guest instructions. Generated code is writable during compilation and read-only while executing.

The JIT can group Thumb IT instructions with scalar loads and stores when every instruction in the group uses the same condition. A false condition skips the memory accesses entirely. If a memory check fails, the interpreter resumes at that access with the remaining IT mask. This keeps earlier writes intact and avoids repeating them. Sonic 1 uses this pattern to skip transparent pixels and copy colors from a palette.

Physical iPhone and iPad builds include the same backend. For optional JIT, install PortQuarry as a standalone app with development signing that grants `get-task-allow`, and enable Developer Mode. [iOS installation guide](ios-sideload.md)

Inside [Gnoix](https://github.com/oilycn/Gnoix)'s container, PortQuarry uses Gnoix’s built-in JIT instead of StikDebug. Gnoix attaches its own debugger when it starts the guest with JIT enabled. It mounts the developer disk image automatically (Personalized DDI on iOS 17.4–26.3, Cryptex DDI on iOS 26.4 and later, including iOS 27; the open-source image is downloaded once and cached) and its TXM debugger answers the same `brk #0xf00d` requests as StikDebug’s `universal.js`. PortQuarry recognizes an attached Gnoix debugger and prepares executable memory automatically, so no StikDebug or LocalDevVPN setup is needed. In Gnoix’s multitasking container, turn on JIT for PortQuarry in its app details and open it again; **Enable JIT with Gnoix** in the gear menu writes that per-app preference and asks you to reopen PortQuarry. Gnoix’s built-in JIT serves multitasking guests, so classic single-app launches keep the StikDebug/LLDB routes below.

- On devices that support debugger-only JIT, launch under Xcode or LLDB or use StikDebug without a script. PortQuarry also recognizes a debugger that has already detached.
- On iOS 26 or later, pair StikDebug and connect LocalDevVPN. Open PortQuarry from the iOS Home Screen, go to the gear menu, and select **Enable JIT with StikDebug**. Confirm **Enable and Run Script** for StikDebug’s bundled `universal.js` when prompted, then switch back to the same PortQuarry session. Repeat the request after quitting PortQuarry. [StikDebug setup](https://github.com/StikDebug/StikDebug#how-to-enable-jit) · [Pairing by iOS version](https://github.com/StikDebug/StikDebug/blob/main/PAIRING.md)

On the tested iPhone 11 with iOS 26.0.1 and StikDebug 3.2.2, the script ran after enabling **Settings → Behavior → Always Run Scripts** in StikDebug. A debugger-only session on that phone left the interpreter active; when StikDebug attaches without its script and JIT stays off, the JIT section in the gear menu now says to turn that setting on. [iPhone 11 and Pixel 6 measurements](compatibility.md#dungeon-hunter-3-jit-comparison)

A regular launch uses the interpreter. The FPS display shows `JIT` once the visible guest has executed a compiled block. Set `PQ_IOS_JIT=0` to force the interpreter for a comparison. **Share JIT Log…** in the JIT settings exports `Documents/Diagnostics/jit.log`, which records the StikDebug or Gnoix handoff, debugger state, executable memory checks, and the first compiled block that actually executed. The log keeps recent launches so you can share it after reopening the app. `PQ_CAPTURE=1` starts a fresh log for automated checks.

To run the CPU suite with the JIT on Apple Silicon, use `cargo test --locked --release --manifest-path cpu/Cargo.toml --features android-jit`.

See the [archived interpreter documentation](https://github.com/atomsprout/portquarry/tree/5ea6006/docs/interpreter.md) for early benchmarks and comparison tools.
