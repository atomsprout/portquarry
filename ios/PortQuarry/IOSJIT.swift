import UIKit

/// The debugger marks legacy devices for JIT. Devices with TXM also need the script to prepare memory.
@MainActor
final class IOSJIT: ObservableObject {
    static let shared = IOSJIT()

    private enum RequestState {
        case idle, attached, waiting, ready, failed(String)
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

    var actionTitle: String {
        if case .attached = request { return "Prepare JIT with Attached StikDebug" }
        return "Enable JIT with StikDebug"
    }

    var status: String {
        switch request {
        case .idle: return "JIT is off. StikDebug uses universal.js to prepare JIT for this launch."
        case .attached: return "A debugger is attached. Continue only if you selected universal.js for this PortQuarry process in StikDebug. Otherwise, end that debug session and try again."
        case .waiting: return "Waiting for StikDebug. Confirm the request if prompted, then return to PortQuarry."
        case .ready: return "JIT is ready for this launch. It appears next to fps once the guest runs compiled code."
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
        if Self.traced() {
            // An ordinary debugger cannot handle the script's requests. Ask the user to
            // confirm they selected universal.js before using an existing attachment.
            if case .attached = request {
                prepare(opening: nil)
            } else {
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

    #if !targetEnvironment(simulator)
    private func prepare(opening url: URL?) {
        request = .waiting
        Task {
            let application = UIApplication.shared
            defer { endBackgroundTask() }
            if let url {
                backgroundTask = application.beginBackgroundTask(withName: "Prepare PortQuarry JIT") {
                    self.endBackgroundTask()
                }
                guard await application.open(url) else {
                    request = .failed("Could not open StikDebug. Install StikDebug and complete its device setup first.")
                    return
                }
            }
            let prepared = await Task.detached(priority: .userInitiated) {
                // Leave time to confirm the request or set up the tunnel in StikDebug.
                // iOS may suspend this task until the user returns to PortQuarry.
                var foregroundChecksRemaining = 250
                while foregroundChecksRemaining > 0 {
                    if Self.traced(), Self.debugged() { return pq_ios_jit_prepare() }
                    guard url != nil else { return false }
                    if await UIApplication.shared.applicationState == .active {
                        foregroundChecksRemaining -= 1
                    }
                    try? await Task.sleep(for: .milliseconds(100))
                }
                return false
            }.value
            request = prepared ? .ready : .failed("JIT is still off. Check the connection and script in StikDebug, then try again from this PortQuarry session.")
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
