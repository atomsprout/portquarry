import UIKit

/// The debugger marks legacy devices for JIT. Devices with TXM also need the script to prepare memory.
@MainActor
final class IOSJIT: ObservableObject {
    static let shared = IOSJIT()

    private enum RequestState {
        case idle, waiting, ready, failed(String)
    }

    @Published private var request = RequestState.idle
    private let disabled = ProcessInfo.processInfo.environment["PQ_IOS_JIT"] == "0"
    private var backgroundTask = UIBackgroundTaskIdentifier.invalid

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

    var showsStikDebug: Bool { requiresScript && !disabled }

    var status: String {
        switch request {
        case .idle: return "JIT is off. StikDebug uses universal.js to prepare JIT for this launch."
        case .waiting: return "Waiting for StikDebug to prepare JIT…"
        case .ready: return "JIT is ready for this launch. It appears next to fps once the guest runs compiled code."
        case .failed(let message): return message
        }
    }

    var canRequest: Bool {
        switch request {
        case .waiting, .ready: return false
        case .idle, .failed: return showsStikDebug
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
        pq_ios_jit_allow_legacy(!disabled && !requiresScript && Self.debugged())
        #endif
    }

    func enableWithStikDebug() {
        #if !targetEnvironment(simulator)
        guard canRequest, let bundleID = Bundle.main.bundleIdentifier else { return }
        let getTaskAllow: UInt32 = 0x00000004 // CS_GET_TASK_ALLOW
        guard Self.signingFlags() & getTaskAllow != 0 else {
            request = .failed("This installation cannot be debugged. Sign PortQuarry with a development profile that grants get-task-allow.")
            return
        }
        guard !Self.traced() else {
            request = .failed("A debugger is already attached. Quit and reopen PortQuarry, then try again here.")
            return
        }
        var parts = URLComponents()
        parts.scheme = "stikdebug"
        parts.host = "enable-jit"
        parts.queryItems = [URLQueryItem(name: "bundle-id", value: bundleID),
                            URLQueryItem(name: "pid", value: String(getpid())),
                            URLQueryItem(name: "script-name", value: "universal.js")]
        guard let url = parts.url else { return }
        request = .waiting
        Task {
            let application = UIApplication.shared
            backgroundTask = application.beginBackgroundTask(withName: "Prepare PortQuarry JIT") {
                self.endBackgroundTask()
            }
            defer { endBackgroundTask() }
            guard await application.open(url) else {
                request = .failed("Could not open StikDebug. Install StikDebug and complete its device setup first.")
                return
            }
            let prepared = await Task.detached(priority: .userInitiated) {
                // The guest and the settings stay usable while StikDebug connects.
                let deadline = ContinuousClock.now + .seconds(25)
                while ContinuousClock.now < deadline {
                    if Self.traced(), Self.debugged() { return pq_ios_jit_prepare() }
                    try? await Task.sleep(for: .milliseconds(100))
                }
                return false
            }.value
            request = prepared ? .ready : .failed("JIT could not be prepared. Check StikDebug’s connection and universal.js, then try again.")
        }
        #endif
    }

    #if !targetEnvironment(simulator)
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
