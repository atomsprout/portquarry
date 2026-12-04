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

`cpu/src/native.rs` implements several common QuartzCore compositing pixel loops. After checking the firmware version, the runtime registers these routines at their corresponding guest addresses. The interpreter calls the Rust implementation when it reaches one of those addresses. The original firmware drawing code still renders the guest windows and app UI. [Home Screen and frame delivery on both platforms](compatibility.md#portquarry-023-performance-retest)

## ARM64 JIT

```sh
make android-apk
PQ_ANDROID_JIT=0 make android-apk # Interpreter-only comparison build
```

Android arm64 builds compile frequently executed blocks of guest ARM and Thumb integer and memory instructions to AArch64 by default. The interpreter handles system calls, unsupported instructions, memory faults, and breakpoints. Each block retires at most 16 guest instructions. Generated code is writable during compilation and read-only while executing.

Physical iPhone and iPad builds include the same backend. A development-signed app tries to use it if Xcode or LLDB is already attached at startup. A regular launch uses the interpreter, as does a launch that cannot allocate executable memory. The FPS display shows `JIT` once the visible guest has executed a compiled block. To compare both modes, keep the debugger attached and set `PQ_IOS_JIT=0` in the comparison launch. With `PQ_CAPTURE=1`, `Documents/Diagnostics/jit.log` records the first compiled block that actually executed.

To run the CPU suite with the JIT on Apple Silicon, use `cargo test --locked --release --manifest-path cpu/Cargo.toml --features android-jit`.

See the [archived interpreter documentation](https://github.com/atomsprout/portquarry/tree/5ea6006/docs/interpreter.md) for early benchmarks and comparison tools.
