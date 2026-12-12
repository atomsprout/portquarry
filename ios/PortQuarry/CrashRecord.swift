import Foundation
import UIKit

/// The crash record, always on and kept on the device in Documents/Diagnostics/Crashes.
/// Each launch notes what PortQuarry is doing. A fatal signal, a runtime panic or an uncaught
/// exception adds its details, and the next launch offers to share that report. When iOS ends
/// the app without a signal, as it does when memory runs out, the notes of that launch stay in
/// previous.txt. Nothing is sent unless the user shares the file.
enum CrashRecord {
    private static let exportedReports = 3
    private static let sampleInterval: TimeInterval = 30
    private static var sampler: Timer?
    /// The report the previous launch left, until the user has answered the offer to share it.
    private(set) static var newReport: URL?

    static var directory: URL {
        FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Diagnostics/Crashes", isDirectory: true)
    }

    static func start(session: GuestSession) {
        #if !targetEnvironment(simulator)
        var report = [CChar](repeating: 0, count: 2048)
        if pq_crash_install(directory.path, Report.details(session: session), &report, report.count) {
            newReport = URL(fileURLWithPath: String(cString: report))
        }
        NSSetUncaughtExceptionHandler { exception in
            pq_crash_fatal("Uncaught exception \(exception.name.rawValue): \(exception.reason ?? "no reason")\n"
                           + exception.callStackSymbols.joined(separator: "\n"))
        }
        sampler = Timer.scheduledTimer(withTimeInterval: sampleInterval, repeats: true) { [weak session] _ in
            guard let session else { return }
            // What iOS 6 apps have played so far tells a silent game that never asked for
            // sound from one whose sound was lost on the way out.
            var played = [CChar](repeating: 0, count: 512)
            pq_guest_audio_summary(&played, played.count)
            let sound = String(cString: played)
            pq_crash_note("\(session.phaseDescription), \(session.framesPerSecond) fps, "
                          + "compiled code \(session.jitActive ? "running" : "not running"), "
                          + "memory \(DiagnosticLog.footprintMegabytes()) MB, "
                          + "sound played: \(sound.isEmpty ? "none" : sound)")
        }
        // For checking the record on a device: PQ_CRASH_TEST=panic or signal, ten seconds in.
        if let kind = ProcessInfo.processInfo.environment["PQ_CRASH_TEST"] {
            DispatchQueue.main.asyncAfter(deadline: .now() + 10) { pq_crash_test(kind) }
        }
        #endif
    }

    static func note(_ message: String) {
        #if !targetEnvironment(simulator)
        pq_crash_note(message)
        #endif
    }

    /// Whether to offer the previous launch's report now. Automated checks are never asked.
    static var offersReport: Bool {
        newReport != nil && ProcessInfo.processInfo.environment["PQ_CAPTURE"] == nil
    }

    static func answered() {
        newReport = nil
    }

    /// What an export includes, oldest first: the newest crash reports, then the notes of the
    /// previous launch and of this one.
    static func exportedFiles() -> [URL] {
        let items = (try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)) ?? []
        let reports = items.filter { $0.lastPathComponent.hasPrefix("crash-") && $0.pathExtension == "txt" }
            .sorted { $0.lastPathComponent > $1.lastPathComponent }
        let notes = ["previous.txt", "current.txt"].map { directory.appendingPathComponent($0) }
            .filter { FileManager.default.fileExists(atPath: $0.path) }
        return Array(reports.prefix(exportedReports)).reversed() + notes
    }
}
