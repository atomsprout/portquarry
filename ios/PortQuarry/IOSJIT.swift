import UIKit

/// The debugger marks legacy devices for JIT. Devices with TXM also need the script to prepare memory.
@MainActor
final class IOSJIT: ObservableObject {
    static let shared = IOSJIT()

    private enum RequestState {
        case idle, attached, waiting, ready, failed(String)
    }

    @Published private var request = RequestState.idle
    @Published private(set) var diagnosticsLog: URL?
    private let disabled = ProcessInfo.processInfo.environment["PQ_IOS_JIT"] == "0"
    private var backgroundTask = UIBackgroundTaskIdentifier.invalid
    private var legacyAllowed: Bool?

    let requiresScript: Bool = {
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

    var showsStikDebug: Bool {
        #if targetEnvironment(simulator)
        return false
        #else
        // A debugger may attach on older iOS 26 hardware without getting executable pages.
        if #available(iOS 26, *) { return !disabled }
        return false
        #endif
    }

    var actionTitle: String {
        if case .attached = request { return L("Prepare JIT with Attached StikDebug") }
        return L("Enable JIT with StikDebug")
    }

    var status: String {
        switch request {
        case .idle where Self.available: return L("JIT is available for this launch. It appears next to fps once the guest runs compiled code.")
        case .idle: return L("JIT is off. StikDebug uses universal.js to prepare JIT for this launch.")
        case .attached: return L("A debugger is attached. Continue only if you selected universal.js for this PortQuarry process in StikDebug. Otherwise, end that debug session and try again.")
        case .waiting: return L("Waiting for StikDebug. Confirm the request if prompted, then return to PortQuarry.")
        case .ready: return L("JIT is ready for this launch. It appears next to fps once the guest runs compiled code.")
        case .failed(let message): return message
        }
    }

    var canRequest: Bool {
        switch request {
        case .waiting, .ready: return false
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

    func startAutomatedRequest() {
        guard ProcessInfo.processInfo.environment["PQ_STIKDEBUG"] == "1", case .idle = request else { return }
        enableWithStikDebug()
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
