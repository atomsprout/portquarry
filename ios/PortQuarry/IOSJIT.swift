import ObjectiveC
import UIKit

/// The debugger marks legacy devices for JIT. Devices with TXM also need the script to prepare memory.
/// Inside Gnoix, that debugger can be Gnoix's own built-in JIT channel instead of StikDebug.
private enum JITDevice {
    static let requiresScript: Bool = {
        #if targetEnvironment(simulator)
        return false
        #else
        let model = Report.model
        if #available(iOS 27, *) {
            return model != "iPad8,11" && model != "iPad8,12"
        }
        guard #available(iOS 26, *) else { return false }
        let isPad = model.hasPrefix("iPad")
        let numbers = model.dropFirst(isPad ? 4 : 6).split(separator: ",").compactMap { Int($0) }
        guard numbers.count == 2 else { return true }
        let minimumMinor = isPad ? 5 : 2
        return numbers[0] > 14 || (numbers[0] == 14 && numbers[1] >= minimumMinor)
        #endif
    }()
}

@MainActor
final class IOSJIT: ObservableObject {
    static let shared = IOSJIT()

    private enum RequestState {
        case idle, attached, waiting, ready, failed(String)
        case gnoixPreparing
        case gnoixNeedsReopen(String)
    }

    @Published private var request = RequestState.idle
    @Published private(set) var diagnosticsLog: URL?
    private let disabled = ProcessInfo.processInfo.environment["PQ_IOS_JIT"] == "0"
    private var backgroundTask = UIBackgroundTaskIdentifier.invalid
    private var legacyAllowed: Bool?
    private var gnoixAutoPrepareStarted = false

    let requiresScript = JITDevice.requiresScript

    var showsStikDebug: Bool {
        #if targetEnvironment(simulator)
        return false
        #else
        // A debugger may attach on older iOS 26 hardware without getting executable pages.
        if #available(iOS 26, *) { return !disabled }
        return false
        #endif
    }

    /// Gnoix's classic single-app mode shares Gnoix's process and sets the `GNOIX_*` paths.
    /// Multitasking guests are a LiveProcess extension and are recognized by Gnoix's bundle or
    /// its `container_boot.log` in the host Documents directory. `XNU_HAS_TXM` covers Gnoix's
    /// headless worker and future builds that export it to regular guests too.
    nonisolated static var isHostedByGnoix: Bool {
        #if targetEnvironment(simulator)
        return false
        #else
        let env = ProcessInfo.processInfo.environment
        if env["XNU_HAS_TXM"] != nil ||
            env["GNOIX_CURRENT_GUEST_APP_PATH"] != nil ||
            env["GNOIX_REAL_DOCUMENTS"] != nil {
            return true
        }
        if NSClassFromString("GnoixMultitaskJITBridge") != nil { return true }
        let bundle = Bundle.main
        let path = bundle.bundleURL.path.lowercased()
        if path.contains("gnoix.app") || path.contains("gnoixprocess") { return true }
        if (bundle.bundleIdentifier ?? "").lowercased().contains("gnoix") { return true }
        if let home = env["LC_HOME_PATH"] {
            let log = URL(fileURLWithPath: home)
                .appendingPathComponent("Documents/container_boot.log")
            if FileManager.default.fileExists(atPath: log.path) { return true }
        }
        return false
        #endif
    }

    /// A multitasking guest runs in Gnoix's LiveProcess extension. Gnoix's host app reads the
    /// per-app JIT preference from LCAppInfo.plist when it starts that extension.
    nonisolated private static var isGnoixClassicGuest: Bool {
        let env = ProcessInfo.processInfo.environment
        return env["GNOIX_CURRENT_GUEST_APP_PATH"] != nil || env["GNOIX_REAL_DOCUMENTS"] != nil
    }

    nonisolated private static var isGnoixMultitaskGuest: Bool {
        isHostedByGnoix && !isGnoixClassicGuest
    }

    nonisolated private static var gnoixJITBridgeAvailable: Bool {
        guard let type = NSClassFromString("GnoixMultitaskJITBridge") else { return false }
        return class_getClassMethod(type, NSSelectorFromString("enableJITForPID:completion:")) != nil
    }

    /// True when the current launch can consume (or request) Gnoix's built-in JIT instead of
    /// opening StikDebug. In classic single-app mode Gnoix does not attach its built-in TXM
    /// debugger, so that mode keeps the existing StikDebug handoff.
    nonisolated private static var gnoixProvidesJIT: Bool {
        guard isHostedByGnoix else { return false }
        return isGnoixMultitaskGuest || gnoixJITBridgeAvailable
    }

    var showsJITPanel: Bool {
        showsStikDebug || (Self.isHostedByGnoix && Self.gnoixProvidesJIT)
    }

    var actionTitle: String {
        if Self.gnoixProvidesJIT { return L("Enable JIT with Gnoix") }
        if case .attached = request { return L("Prepare JIT with Attached StikDebug") }
        return L("Enable JIT with StikDebug")
    }

    var status: String {
        switch request {
        case .idle where Self.available:
            return L("JIT is available for this launch. It appears next to fps once the guest runs compiled code.")
        case .idle where disabled:
            return L("JIT is off. PQ_IOS_JIT=0 turns it off for this launch.")
        case .idle where Self.gnoixProvidesJIT && Self.isGnoixMultitaskGuest:
            return L("JIT is off. Gnoix attaches its built-in JIT when it opens PortQuarry with JIT enabled. Tap Enable JIT with Gnoix, then close PortQuarry's window and open it again from Gnoix. Gnoix downloads and mounts its developer disk image automatically on the first run.")
        case .idle where Self.gnoixProvidesJIT:
            return L("JIT is off. Enable JIT with Gnoix to ask the host to attach its built-in JIT.")
        case .idle: return L("JIT is off. StikDebug uses universal.js to prepare JIT for this launch.")
        case .attached: return L("A debugger is attached. Continue only if you selected universal.js for this PortQuarry process in StikDebug. Otherwise, end that debug session and try again.")
        case .waiting where Self.gnoixProvidesJIT: return L("Waiting for Gnoix to attach its built-in JIT…")
        case .waiting: return L("Waiting for StikDebug. Confirm the request if prompted, then return to PortQuarry.")
        case .ready: return L("JIT is ready for this launch. It appears next to fps once the guest runs compiled code.")
        case .gnoixPreparing: return L("Preparing executable memory with Gnoix's built-in JIT…")
        case .gnoixNeedsReopen(let message): return message
        case .failed(let message): return message
        }
    }

    var canRequest: Bool {
        if Self.gnoixProvidesJIT {
            switch request {
            case .waiting, .ready, .gnoixPreparing: return false
            case .idle, .attached, .failed, .gnoixNeedsReopen: return !disabled
            }
        }
        switch request {
        case .waiting, .ready, .gnoixPreparing, .gnoixNeedsReopen: return false
        case .idle, .attached, .failed: return showsStikDebug
        }
    }

    nonisolated static var available: Bool {
        #if targetEnvironment(simulator)
        return false
        #else
        return pq_ios_jit_available()
        #endif
    }

    func refresh() {
        #if !targetEnvironment(simulator)
        let allowed = !disabled && !requiresScript && Self.debugged()
        if legacyAllowed != allowed {
            Self.log("Debugger-only JIT eligibility: \(allowed)")
            legacyAllowed = allowed
        }
        pq_ios_jit_allow_legacy(allowed)
        if Self.isHostedByGnoix {
            let attached = Self.traced() && Self.debugged()
            Self.log("Gnoix JIT: multitasking=\(Self.isGnoixMultitaskGuest), bridge=\(Self.gnoixJITBridgeAvailable), attached=\(attached), debugged=\(Self.debugged())")
            // Gnoix attaches its built-in TXM debugger before loading the guest. It implements
            // the same brk #0xf00d commands as universal.js, so prepare the executable mapping
            // without going through StikDebug's URL handoff.
            if !disabled && Self.gnoixProvidesJIT && requiresScript && attached && !Self.available {
                startGnoixPrepareIfNeeded()
            }
        }
        #endif
    }

    func startDiagnostics(in directory: URL) {
        #if !targetEnvironment(simulator)
        let file = directory.appendingPathComponent("jit.log")
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            let files = FileManager.default
            let size = (try? files.attributesOfItem(atPath: file.path)[.size] as? NSNumber)?.intValue ?? 0
            if !files.fileExists(atPath: file.path) || size >= 64 * 1024 ||
                ProcessInfo.processInfo.environment["PQ_CAPTURE"] != nil {
                try Data().write(to: file, options: .atomic)
            }
            setenv("PQ_JIT_LOG", file.path, 1)
            diagnosticsLog = file
        } catch {
            Self.log("Could not open the JIT diagnostics file (code \((error as NSError).code))")
        }
        Self.log("PortQuarry \(Report.version) \(Report.installation), \(Report.model), iOS \(UIDevice.current.systemVersion)")
        Self.log("JIT startup: script required=\(requiresScript), explicitly disabled=\(disabled)")
        #endif
    }

    func enableWithStikDebug() {
        #if !targetEnvironment(simulator)
        guard canRequest, let bundleID = Bundle.main.bundleIdentifier else { return }
        let getTaskAllow: UInt32 = 0x00000004 // CS_GET_TASK_ALLOW
        guard Self.signingFlags() & getTaskAllow != 0 else {
            Self.log("StikDebug request rejected: development signing does not grant get-task-allow")
            request = .failed(L("This installation cannot be debugged. Sign PortQuarry with a development profile that grants get-task-allow."))
            return
        }
        if Self.traced() {
            // An ordinary debugger cannot handle the script's requests. Ask the user to
            // confirm they selected universal.js before using an existing attachment.
            if case .attached = request {
                Self.log("User confirmed universal.js for the existing attachment")
                prepare(opening: nil)
            } else {
                Self.log("Debugger already attached: waiting for universal.js confirmation")
                request = .attached
            }
            return
        }
        var parts = URLComponents()
        parts.scheme = "stikdebug"
        parts.host = "enable-jit"
        parts.queryItems = [URLQueryItem(name: "bundle-id", value: bundleID),
                            URLQueryItem(name: "pid", value: String(getpid())),
                            URLQueryItem(name: "script-name", value: "universal.js")]
        guard let url = parts.url else { return }
        prepare(opening: url)
        #endif
    }

    /// The JIT button. Inside Gnoix this uses the host's built-in JIT; otherwise it keeps the
    /// StikDebug handoff.
    func requestJIT() {
        if Self.gnoixProvidesJIT {
            enableWithGnoix()
        } else {
            enableWithStikDebug()
        }
    }

    /// Start Gnoix's built-in JIT for this app. There are three entry points:
    ///  - Gnoix already attached its TXM debugger: prepare executable memory right away.
    ///  - Gnoix's runtime bridge is loaded in this process: ask it to attach for our PID.
    ///  - Gnoix's multitasking guest: set the same per-app JIT preference as Gnoix's UI.
    ///    Gnoix reads it when starting the next guest process and attaches its built-in JIT
    ///    then (including the automatic DDI download/mount on first use).
    func enableWithGnoix() {
        #if !targetEnvironment(simulator)
        guard canRequest else { return }
        if requiresScript && Self.traced() && Self.debugged() {
            startGnoixPrepareIfNeeded(force: true)
            return
        }
        if requestGnoixJITBridge() {
            request = .waiting
            Self.log("Asked Gnoix's built-in JIT bridge to attach to pid \(getpid())")
            Task {
                await waitForGnoixJIT()
            }
            return
        }
        if Self.isGnoixMultitaskGuest {
            if Self.enableGnoixLaunchJIT() {
                request = .gnoixNeedsReopen(L("Gnoix's JIT preference is now on for PortQuarry. Close PortQuarry's window in Gnoix (do not just switch away), then open PortQuarry again. Gnoix will attach its built-in JIT before PortQuarry starts. If the JIT badge stays off, fully quit and reopen Gnoix so it rereads the app's JIT setting."))
            } else {
                request = .gnoixNeedsReopen(L("JIT is off. In Gnoix, open PortQuarry's app details, turn on JIT, then open PortQuarry again. Gnoix's built-in JIT attaches at launch and downloads its developer disk image automatically on the first run."))
            }
            return
        }
        request = .failed(L("Gnoix's built-in JIT is not available in this single-app session. In Gnoix, enable JIT for PortQuarry in its app details and open it from the multitasking container, or use StikDebug for this classic launch."))
        #endif
    }

    func startAutomatedRequest() {
        guard ProcessInfo.processInfo.environment["PQ_STIKDEBUG"] == "1", case .idle = request else { return }
        requestJIT()
    }

    #if !targetEnvironment(simulator)
    nonisolated private static func log(_ message: String) {
        message.withCString { pq_ios_jit_log($0) }
    }

    private func prepare(opening url: URL?) {
        request = .waiting
        Task {
            let application = UIApplication.shared
            defer { endBackgroundTask() }
            if let url {
                Self.log("Opening StikDebug with universal.js for the current process")
                backgroundTask = application.beginBackgroundTask(withName: "Prepare PortQuarry JIT") {
                    Self.log("iOS background time expired while waiting for StikDebug")
                    self.endBackgroundTask()
                }
                guard await application.open(url) else {
                    Self.log("iOS could not open the StikDebug request URL")
                    request = .failed(L("Could not open StikDebug. Install StikDebug and complete its device setup first."))
                    return
                }
                Self.log("iOS accepted the StikDebug request URL")
            }
            let prepared = await Task.detached(priority: .userInitiated) {
                // Leave time to confirm the request or set up the tunnel in StikDebug.
                // iOS may suspend this task until the user returns to PortQuarry.
                var foregroundChecksRemaining = 250
                var lastFlags: (Bool, Bool)?
                while foregroundChecksRemaining > 0 {
                    let flags = (Self.traced(), Self.debugged())
                    if lastFlags.map({ $0 != flags }) ?? true {
                        Self.log("Debugger state: attached=\(flags.0), debugged=\(flags.1)")
                        lastFlags = flags
                    }
                    if flags.0 && flags.1 { return pq_ios_jit_prepare() }
                    guard url != nil else {
                        Self.log("Existing debugger was not ready to prepare JIT")
                        return false
                    }
                    if await UIApplication.shared.applicationState == .active {
                        foregroundChecksRemaining -= 1
                    }
                    try? await Task.sleep(nanoseconds: 100_000_000)
                }
                Self.log("Timed out waiting for a JIT-ready debugger in the foreground")
                return false
            }.value
            if prepared {
                request = .ready
            } else if Self.debugged() && !Self.traced() {
                // StikDebug attached and left without universal.js, which it does by default
                // on hardware it takes for debugger-only JIT.
                if Self.available {
                    request = .ready
                } else {
                    Self.log("StikDebug attached without running universal.js")
                    request = .failed(L("StikDebug attached without running its script, so JIT is still off. In StikDebug, turn on Settings → Behavior → Always Run Scripts, then choose Enable JIT with StikDebug here again."))
                }
            } else {
                request = .failed(L("JIT is still off. Check the connection and script in StikDebug, then try again from this PortQuarry session."))
            }
        }
    }

    private func endBackgroundTask() {
        guard backgroundTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(backgroundTask)
        backgroundTask = .invalid
    }

    /// Ask Gnoix's host to attach the JIT debugger for this process. The class lives in Gnoix's
    /// host framework and is only present when Gnoix has loaded it into this process.
    private func requestGnoixJITBridge() -> Bool {
        let selector = NSSelectorFromString("enableJITForPID:completion:")
        guard let bridge = NSClassFromString("GnoixMultitaskJITBridge"),
              let method = class_getClassMethod(bridge, selector) else { return false }
        typealias Completion = @convention(block) (Bool, AnyObject?) -> Void
        typealias Enable = @convention(c) (AnyObject, Selector, pid_t, Completion) -> Void
        let enable = unsafeBitCast(method_getImplementation(method), to: Enable.self)
        enable(bridge, selector, getpid()) { [weak self] success, message in
            let error = message as? String
            Task { @MainActor in
                self?.receiveGnoixBridgeResult(success: success, message: error)
            }
        }
        return true
    }

    private func receiveGnoixBridgeResult(success: Bool, message: String?) {
        guard success else {
            let detail = message?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            Self.log("Gnoix's built-in JIT bridge failed: \(detail.isEmpty ? "unknown error" : detail)")
            let fallback = L("Check that Developer Mode is on, Gnoix has a pairing file and its developer disk image is mounted.")
            request = .failed(LF("Gnoix could not attach its built-in JIT. %@", detail.isEmpty ? fallback : detail))
            return
        }
        Self.log("Gnoix's built-in JIT bridge finished for pid \(getpid())")
        if !requiresScript && Self.debugged() {
            refresh()
            request = .ready
        }
    }

    /// Poll after the bridge callback so a TXM debugger is visibly attached before we send the
    /// universal.js prepare request. For debugger-only devices CS_DEBUGGED alone is enough.
    private func waitForGnoixJIT() async {
        for _ in 0..<600 {
            if case .failed = request { return }
            if case .ready = request { return }
            if case .gnoixPreparing = request { return }
            if Self.debugged() {
                if !requiresScript {
                    refresh()
                    request = .ready
                    return
                }
                if Self.traced() {
                    startGnoixPrepareIfNeeded(force: true)
                    return
                }
            }
            try? await Task.sleep(nanoseconds: 100_000_000)
        }
        request = .failed(L("Timed out waiting for Gnoix's built-in JIT to attach."))
    }

    /// Gnoix's multitasking host reads `isJITNeeded` / `isJITEnabled` from the guest app's
    /// LCAppInfo.plist and attaches its built-in JIT while starting the extension. Writing the
    /// same two keys as Gnoix's JIT toggle is the supported way for a guest to request it.
    private static func enableGnoixLaunchJIT() -> Bool {
        let fileManager = FileManager.default
        var candidates = [Bundle(for: IOSJIT.self).bundleURL.appendingPathComponent("LCAppInfo.plist")]
        let mainCandidate = Bundle.main.bundleURL.appendingPathComponent("LCAppInfo.plist")
        if mainCandidate.path != candidates[0].path { candidates.append(mainCandidate) }
        guard let path = candidates.first(where: { fileManager.fileExists(atPath: $0.path) }) else {
            log("Gnoix JIT: LCAppInfo.plist was not found next to PortQuarry")
            return false
        }
        do {
            let data = try Data(contentsOf: path)
            var format = PropertyListSerialization.PropertyListFormat.xml
            guard var info = try PropertyListSerialization.propertyList(
                from: data,
                options: [.mutableContainersAndLeaves],
                format: &format
            ) as? [String: Any] else {
                log("Gnoix JIT: LCAppInfo.plist was not a dictionary")
                return false
            }
            if (info["isJITNeeded"] as? Bool) == true && (info["isJITEnabled"] as? Bool) == true {
                log("Gnoix JIT: the per-app JIT preference was already on")
                return true
            }
            info["isJITNeeded"] = true
            info["isJITEnabled"] = true
            let output = try PropertyListSerialization.data(fromPropertyList: info, format: format, options: 0)
            try output.write(to: path, options: .atomic)
            log("Gnoix JIT: enabled the per-app JIT preference in LCAppInfo.plist")
            return true
        } catch {
            log("Gnoix JIT: could not update LCAppInfo.plist (code \((error as NSError).code))")
            return false
        }
    }

    private var gnoixPrepareInFlight: Bool {
        if case .gnoixPreparing = request { return true }
        return false
    }

    private func startGnoixPrepareIfNeeded(force: Bool = false) {
        if !force && (gnoixAutoPrepareStarted || gnoixPrepareInFlight) { return }
        gnoixAutoPrepareStarted = true
        request = .gnoixPreparing
        Self.log("Gnoix's built-in JIT debugger is attached; preparing executable memory")
        Task {
            let prepared = await Task.detached(priority: .userInitiated) {
                pq_ios_jit_prepare()
            }.value
            if prepared {
                request = .ready
            } else {
                request = .failed(L("Gnoix's built-in debugger is attached, but preparing executable memory failed. Check the JIT log and confirm Gnoix's developer disk image finished mounting, then try again."))
            }
        }
    }

    nonisolated private static func debugged() -> Bool {
        let debuggedFlag: UInt32 = 0x10000000 // CS_DEBUGGED, retained after detach
        return signingFlags() & debuggedFlag != 0
    }

    nonisolated private static func signingFlags() -> UInt32 {
        let statusOperation: UInt32 = 0 // CS_OPS_STATUS
        var flags: UInt32 = 0
        return csops(getpid(), statusOperation, &flags, MemoryLayout<UInt32>.size) == 0 ? flags : 0
    }

    nonisolated private static func traced() -> Bool {
        var query = [CTL_KERN, KERN_PROC, KERN_PROC_PID, getpid()]
        var process = kinfo_proc()
        var size = MemoryLayout<kinfo_proc>.stride
        return sysctl(&query, u_int(query.count), &process, &size, nil, 0) == 0
            && size == MemoryLayout<kinfo_proc>.stride && process.kp_proc.p_flag & P_TRACED != 0
    }
    #endif
}
