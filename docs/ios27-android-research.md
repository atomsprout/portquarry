# iOS 27 在 Android 应用内运行的可行性调研

调研记录更新于 2026 年 12 月 1 日。

目标是在原厂 Android 手机上侧载一个 APK，在应用窗口里本地运行 iOS 27。手机保持 Bootloader 锁定，用户无需 root、ADB 授权或电脑。运行引擎不依赖 QEMU 或 TCG。首个可交互的版本应能进入 iOS 主屏，打开原版「设置」，退出后返回 Android，并在下次启动时保留来宾数据。

**值得先做原型。** 公开实机记录分别验证了普通 APK 运行较早的 iOS、用 Android 自带的虚拟化运行 XNU，以及用非 QEMU 引擎启动 iOS 27。把这些条件同时放进普通侧载 APK，仍需单独验证。严格遵守安装条件时，优先验证 ARM64 用户态原生执行。允许开发授权时，Pixel 10 的 AVF 可用于验证 iOS 27 的内核和系统服务。

## 已验证的参考实现

| 项目 | 已验证的结果 | 对 PortQuarry 的参考价值 |
| --- | --- | --- |
| ASoftware Android | 原厂 Galaxy S25 Ultra 在 APK 内运行 iOS 26.6.2。QEMU 执行内核一侧，兼容的用户态指令直接在手机 CPU 上运行，图形经 Metal 到 Vulkan。 | Android 应用内运行、图形接入和快照恢复。公开版的来宾版本和 QEMU 依赖与本项目目标不同。[项目架构](https://github.com/alpersamur3/asoft-ios-android#how-it-works) |
| Scion AVF | Pixel 10（Tensor G5）通过系统 `crosvm` 和 pKVM，在非保护虚拟机里运行适配后的 XNU 与 iOS 16.5 用户态。项目报告约 80 秒到主屏，触控当时仍在调试。 | 不依赖 QEMU 的硬件虚拟化先例。开发探针用了 ADB 授权与隐藏 API 开发豁免。公开记录未给出那次带界面测试的 Android 固件版本和虚拟机资源配置。2 GB RAM、1 vCPU 是最小 XNU 探针的配置。[实机结果](https://github.com/Scion-Project/scion/blob/85da5f6133ad6dcff8ec1076160c27878eef699a/README.md#L13-L24) · [AVF 来宾与探针](https://github.com/Scion-Project/scion-kernel/blob/main/avf/README.md) |
| HakiOS | 在桌面 QEMU `virt` 和 TCG 下，运行适配后的 XNU 与 iPhone 11 的 iOS 27.2（`24B119`）用户态。软件渲染到主屏、控制中心和「关于本机」。 | 可参考来宾启动行为、触控和软件渲染。该次实验分配了 10 GB 来宾 RAM，约 4.27 GB 系统镜像放在来宾 RAM，约 12 分钟到锁屏。这些数字只对应这次桌面实验。[启动记录](https://github.com/oosexgang/hakios-xnu-kernel/blob/a5f7baeb48293d39a309268551478fafc69cdada/Documentation/darwin26-boot.md#L217-L251) |
| OneiOS | 在已 root 的 Galaxy S24 Ultra 上，把适配后的 XNU 放进 Linux 用户态，让 iOS 进程的系统调用和异常由它处理。项目记录了 iOS 27.2.1 到主屏。 | 最接近目标的非 QEMU iOS 27 实机例子。现有安装和宿主集成依赖 root。[架构](https://github.com/akshaynexus/OneiOS/blob/main/docs/architecture.md) · [实机状态](https://github.com/akshaynexus/OneiOS/blob/b1e9ea2bc13c585f2eed63df79b22058b0aa8492/docs/releases.md) |
| MachGate | 在 ARM64 Linux 上，把 Mach-O 的 `svc` 改写成跳到宿主处理入口，其余兼容指令原生执行。公开验证覆盖单线程命令行程序。 | 直接参考系统调用入口的设计。Android APK 和 iOS 系统服务仍需独立验证。项目声明暂未确定许可证，参考设计即可，复用代码需取得许可。[实现与许可](https://github.com/kapabl/machgate/blob/b80f1b91b7baccc34cf488cf50383c4567a6a088/README.md#license) |

ASoftware 的 S25 Ultra 数据可以作为量级参考。iOS 26.6.2 的冷启动约两分钟，快照恢复约 6–8 秒。较早的 v0.1.2 开发构建测得「设置」约 2.1 秒打开，滚动约 14 fps。首次安装另算，v0.1.6 在固件文件已在手机上时仍用了约 99 分钟。iOS 27 的性能要在目标机上单独测量。[启动和恢复](https://github.com/alpersamur3/asoft-ios-android/releases/tag/v0.1.7) · [交互数据](https://github.com/alpersamur3/asoft-ios-android/releases/tag/v0.1.2) · [安装数据](https://github.com/alpersamur3/asoft-ios-android/releases/tag/v0.1.6)

## 两条实现路线

### 普通 APK 中原生执行 ARM64 用户态

先在 APK 沙箱内加载一个自编译的 ARM64 Mach-O，把明确识别的 `svc` 入口接到宿主 stub。计算代码直接在兼容的 CPU 上执行。分别测量纯计算、系统调用和多进程消息，再扩展到 `arm64e`、现代 `dyld`、线程和缺页处理、Mach IPC 以及图形。计算代码有机会接近原生速度，系统交互和渲染的耗时取决于兼容层的实现。普通 APK 对可执行映射和代码加载的限制也要在目标机上验证。[MachGate 实现](https://github.com/kapabl/machgate#how-it-works) · [Apple dyld 的 arm64e 格式](https://github.com/apple-oss-distributions/dyld/blob/main/include/mach-o/fixup-chains.h) · [Android 可执行文件规则](https://developer.android.com/about/versions/10/behavior-changes-10#execute-permission)

当前 PortQuarry 可复用 APK 构建签名、文件选择、触控、画面展示和应用生命周期。Android 已默认用 JIT 把频繁执行的 ARMv7 来宾指令编译为 AArch64。现有 Mach-O 加载器和固件导入针对 32 位来宾及旧固件。iOS 27 需要新的来宾后端。若验收还要求运行 XNU 本身，用户态 `svc` 入口改写只覆盖来宾应用这一层，XNU 仍需要其执行环境。[PortQuarry 架构](../README.zh-CN.md#架构) · [Android JIT](interpreter.md#android-jit) · [Mach-O 加载器](../runtime/src/macho.rs#L82) · [Android 宿主接口](../android/src/dev/portquarry/android/NativeRuntime.java)

### Pixel 10 上用 AVF 验证 XNU

使用 Scion 的 iOS 16.5 实机结果作为对照，再为 iOS 27 适配 crosvm 虚拟硬件上的启动、磁盘、显示与触控。虚拟机内的 XNU 可以处理来宾 `svc`，因此这条路线可以独立验证 iOS 27 来宾，省去自行实现 Darwin 系统调用层。首个里程碑是 XNU 启动、挂载系统盘并到达真正的 `launchd`。[Scion AVF 来宾实现](https://github.com/Scion-Project/scion-kernel/blob/main/avf/README.md)

AVF 机型覆盖需要实测。Android 17 允许设备提供受保护虚拟机、非保护虚拟机或两者兼有，系统 `crosvm` 提供的虚拟设备也会约束来宾。启动自定义来宾还需要 `USE_CUSTOM_VIRTUAL_MACHINE` 等权限。Pixel 10 的开发设置适合做原型。普通侧载 APK 默认没有这项权限，严格的零 ADB 交付需要独立于 AVF 的运行路线。[Android 17 兼容性规范](https://source.android.com/docs/compatibility/17/android-17-cdd#917_android_virtualization_framework) · [AOSP 自定义虚拟机权限](https://android.googlesource.com/platform/packages/modules/Virtualization/+/0f849a4bdf2e42e24986f05b0a6c9f8060320c8a/android/virtmgr/src/aidl.rs) · [Scion AVF 研究](https://github.com/Scion-Project/scion-avf)

## 验收关卡

1. **机型和权限**。在选定的原厂 Android 设备上，从 APK 启动测试来宾。产品路线按零 ADB 验收，AVF 实验记录实际使用的开发权限和固件版本。
2. **运行引擎和启动**。原生执行路线先加载自编译的 ARM64 Mach-O，验证计算与 `svc` 往返，再启动 iOS 27 用户态。AVF 路线先复现 iOS 16.5，再用串口确认 iOS 27 XNU 挂载系统盘并进入 `launchd`。
3. **系统界面与数据**。显示 SpringBoard，触控解锁，打开原版「设置」，重启后确认设置保留。
4. **图形和交互**。记录冷启动、触控到出画延迟和持续滚动帧率。先得到软件渲染数据，再评估 GPU 加速所需的工作。
5. **资源和稳定性**。反复验证冷启动、退出和前后台切换，记录峰值内存、温度及 Android 回收进程时的行为。
6. **首次安装和交付**。在手机内完成固件准备和完整性校验，验证下载中断恢复和安装空间。发布前确认固件使用与分发所需的权利。Apple 的标准 iOS 许可将使用范围限定为 Apple 品牌设备。[Apple iOS 27 许可第 2 节](https://www.apple.com/legal/sla/docs/iOS27_iPadOS27.pdf#page=2)

首个可交互原型的功能范围是主屏和原版系统 App。Apple Pay 等功能另有专用安全硬件和 Apple 的服务端依赖。[Apple Pay 安全架构](https://support.apple.com/en-ie/guide/security/sec2561eb018/web)
