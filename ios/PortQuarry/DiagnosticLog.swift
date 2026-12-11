import Foundation
import UIKit

/// An opt-in log of each launch, kept in Documents/Diagnostics/Logs so users can send it when
/// something goes wrong. It holds the runtime's messages and panics (standard output and error),
/// what the guest apps print, what PortQuarry did (sessions, failures, memory warnings, going to
/// the background), and every ten seconds the phase, frame rate, memory use and thermal state.
/// The crash record's details of a fatal signal end the log. iOS ends an app that uses too much
/// memory without a signal; then the samples show the memory rising until the log stops.
enum DiagnosticLog {
    static let enabledKey = "diagnosticLog"
    private static let keptLogs = 10
    private static let exportedLogs = 3
    private static let queue = DispatchQueue(label: "dev.portquarry.diagnostic-log")
    private(set) static var current: URL?
    private static var sampler: Timer?

    static var isEnabled: Bool { UserDefaults.standard.bool(forKey: enabledKey) }

    static var directory: URL {
        FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Diagnostics/Logs", isDirectory: true)
    }

    /// Starts a new log for this launch if the setting is on. Automated checks keep their own files.
    static func startIfEnabled(session: GuestSession) {
        guard isEnabled, current == nil, ProcessInfo.processInfo.environment["PQ_CAPTURE"] == nil else { return }
        let files = FileManager.default
        try? files.createDirectory(at: directory, withIntermediateDirectories: true)
        for old in logs().dropFirst(keptLogs - 1) {
            try? files.removeItem(at: old)
        }
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyyMMdd-HHmmss"
        let file = directory.appendingPathComponent("session-\(formatter.string(from: Date())).log")
        guard files.createFile(atPath: file.path, contents: nil),
              startCapture(file) else { return }
        setvbuf(stdout, nil, _IOLBF, 0)
        current = file
        setenv("PQ_GUEST_LOG", file.path, 1)
        setenv("PQ_GUEST_LOG_APPEND", "1", 1)
        write("Diagnostic log started")
        write(header(session: session))
        sampler = Timer.scheduledTimer(withTimeInterval: 10, repeats: true) { [weak session] _ in
            guard let session else { return }
            write("sample: \(session.phaseDescription), \(session.framesPerSecond) fps, "
                  + "compiled code \(session.jitActive ? "running" : "not running"), "
                  + "memory \(footprintMegabytes()) MB, thermal \(thermalState)")
        }
    }

    /// Stops writing; standard output and error go back to the system.
    static func stop() {
        guard current != nil else { return }
        write("Diagnostic log stopped")
        sampler?.invalidate()
        sampler = nil
        current = nil
        unsetenv("PQ_GUEST_LOG")
        unsetenv("PQ_GUEST_LOG_APPEND")
        #if !targetEnvironment(simulator)
        pq_diagnostics_stop()
        #endif
    }

    /// Sends standard output and error into `file`. The simulator build has no Rust runtime,
    /// so there only the app's own lines are logged.
    private static func startCapture(_ file: URL) -> Bool {
        #if targetEnvironment(simulator)
        return true
        #else
        return file.path.withCString { pq_diagnostics_start($0) }
        #endif
    }

    /// Adds a timestamped line, and notes it in the crash record. The log itself gets nothing
    /// while it is off.
    static func write(_ message: String) {
        if !message.hasPrefix("sample: ") { CrashRecord.note(message) }
        guard current != nil else { return }
        let stamp = ISO8601DateFormatter.string(from: Date(), timeZone: .current,
                                                formatOptions: [.withFullDate, .withFullTime, .withFractionalSeconds])
        queue.sync {
            print("[PortQuarry \(stamp)] \(message)")
            fflush(stdout)
        }
    }

    /// Newest first.
    static func logs() -> [URL] {
        let items = (try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)) ?? []
        return items.filter { $0.lastPathComponent.hasPrefix("session-") && $0.pathExtension == "log" }
            .sorted { $0.lastPathComponent > $1.lastPathComponent }
    }

    /// One text file with the newest logs, the JIT log and the crash record, ready to share.
    static func export(jitLog: URL?) -> URL? {
        let parts = Array(logs().prefix(exportedLogs)).reversed() + (jitLog.map { [$0] } ?? [])
            + CrashRecord.exportedFiles()
        guard !parts.isEmpty else { return nil }
        var text = "PortQuarry \(Report.version), \(UIDevice.current.systemName) \(UIDevice.current.systemVersion), "
            + "\(Report.model)\n"
        for part in parts {
            guard let data = try? Data(contentsOf: part) else { continue }
            text += "\n===== \(part.lastPathComponent) =====\n"
            text += String(decoding: data.suffix(4 * 1024 * 1024), as: UTF8.self)
        }
        let output = FileManager.default.temporaryDirectory.appendingPathComponent("PortQuarry-log.txt")
        do {
            try text.write(to: output, atomically: true, encoding: .utf8)
            return output
        } catch {
            return nil
        }
    }

    private static func header(session: GuestSession) -> String {
        let defaults = UserDefaults.standard
        let options = ["guestNetwork", "sound", "bitmapAcceleration", "uikitWindowServer"].map { key in
            "\(key)=\(defaults.object(forKey: key).map { "\($0)" } ?? "default")"
        }
        let apps = session.applications.map(\.lastPathComponent)
        return """
        \(Report.details(session: session))
        JIT: \(IOSJIT.available ? "allowed" : "not allowed")
        Options: \(options.joined(separator: ", "))
        Apps: \(apps.isEmpty ? "none" : apps.joined(separator: ", "))
        """
    }

    static func footprintMegabytes() -> Int {
        var memory = task_vm_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
        let result = withUnsafeMutablePointer(to: &memory) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
            }
        }
        return result == KERN_SUCCESS ? Int(memory.phys_footprint >> 20) : 0
    }

    private static var thermalState: String {
        switch ProcessInfo.processInfo.thermalState {
        case .nominal: return "nominal"
        case .fair: return "fair"
        case .serious: return "serious"
        case .critical: return "critical"
        @unknown default: return "unknown"
        }
    }
}
