import AVFAudio
import CoreGraphics
import Foundation
import ImageIO
import UIKit
import UniformTypeIdentifiers

/// Where the guest's frames are shown.
protocol GuestDisplay: AnyObject {
    func show(_ frame: CGImage?)
}

/// Owns the guest session and the display and input it shares with the host app.
final class GuestSession: ObservableObject {
    static let shared = GuestSession()

    enum Phase: Equatable {
        case starting
        case idle
        case importing(Double)
        case installing(String, Double)
        case running(String)
        case failed(String)

        /// Without progress figures, so a log line marks each step once.
        var description: String {
            switch self {
            case .starting: return "starting"
            case .idle: return "idle"
            case .importing: return "importing firmware"
            case .installing(let label, _): return "installing \(label)"
            case .running(let title): return "running \(title)"
            case .failed(let message): return "failed: \(message)"
            }
        }
    }

    @Published private(set) var phase: Phase = .starting {
        didSet {
            // Progress updates come many times a second; the log keeps each change of step.
            if phaseDescription != oldValue.description { DiagnosticLog.write("phase: \(phaseDescription)") }
        }
    }

    var phaseDescription: String { phase.description }
    /// Frames go to `display` directly. Publishing each one would rebuild the views around it.
    private(set) var image: CGImage? {
        didSet {
            display?.show(image)
            if showsGuest != (image != nil) { showsGuest = image != nil }
        }
    }
    @Published private(set) var showsGuest = false
    weak var display: GuestDisplay? {
        didSet { display?.show(image) }
    }
    /// The layer the guest's thread shows each frame on as soon as it is drawn, without waiting
    /// for the main thread. `PQ_DIRECT_PRESENT=0` leaves it to the main thread.
    static let presentsDirectly = ProcessInfo.processInfo.environment["PQ_DIRECT_PRESENT"] != "0"
    var directLayer: CALayer? {
        get { frameLock.lock(); defer { frameLock.unlock() }; return directLayerStorage }
        set { frameLock.lock(); directLayerStorage = newValue; frameLock.unlock() }
    }
    private var directLayerStorage: CALayer?

    /// Shows `frame` on `layer` from any thread.
    static func present(_ frame: CGImage?, on layer: CALayer) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        // Frames at the guest's own 320 × 480 keep their pixels sharp.
        layer.magnificationFilter = (frame?.width ?? 0) <= 320 ? .nearest : .linear
        layer.contents = frame
        CATransaction.commit()
        if !Thread.isMainThread {
            CATransaction.flush()
        }
    }

    @Published private(set) var framesPerSecond = 0
    @Published private(set) var jitActive = false
    @Published private(set) var firmware: URL?
    @Published var shortcutError: String?
    @Published var requestedRemoval: URL?
    @Published var removalError: String?
    /// The app being copied in from the file picker or another app, by name.
    @Published private(set) var addingApplication: String?
    /// Why the last app could not be added.
    @Published var applicationError: String?
    /// Why the last firmware install or import failed; the firmware from before it stays in use.
    @Published private(set) var firmwareError: String?

    private var started = false
    private var rustGuest: RustGuest?
    private var preferencesTask = UIBackgroundTaskIdentifier.invalid
    private let frameLock = NSLock()
    private let displayColorSpace = CGColorSpaceCreateDeviceRGB()
    private var pendingFrame: (image: CGImage, jitActive: Bool, cpu: Double)?
    private var frameScheduled = false
    private var lastSample: (time: Double, spent: Double)?
    private var frameCount = 0
    private var frameWindow = Date()
    private var totalFrames = 0
    private var peakFramesPerSecond = 0
    private var captureTimer: Timer?
    private var completedScript = false
    private var scriptError: String?
    private var scriptTimings: [String: Int] = [:]
    private var photosAtCaptureStart = Set<URL>()
    private var benchmarkMarks: [String: Double] = [:]
    private var benchmarkFrames: [Double] = []
    private var recordingBenchmark = false
    /// Scripted touches and the frames that changed the picture, in system uptime, to measure how the screen follows a drag.
    private var benchmarkTouches: [[Double]] = []
    private var benchmarkChanges: [Double] = []
    /// The guest thread's CPU time at each entry of `benchmarkChanges`.
    private var benchmarkCPU: [Double] = []
    private var lastFingerprint: UInt64 = 0

    let documents = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
    let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]

    var firmwareDirectory: URL { support.appendingPathComponent("Firmware/ios6", isDirectory: true) }
    private var firmwareImportBase: URL { firmwareDirectory.deletingLastPathComponent() }
    private var firmwareSelection: URL { firmwareImportBase.appendingPathComponent("current") }

    private func firmwareGeneration(_ identifier: UUID) -> URL {
        firmwareImportBase.appendingPathComponent("ios6-\(identifier.uuidString)", isDirectory: true)
    }

    private var importedFirmware: URL? {
        guard let value = try? String(contentsOf: firmwareSelection, encoding: .utf8),
              let identifier = UUID(uuidString: value) else { return nil }
        return firmwareGeneration(identifier)
    }
    private var legacyDataDirectory: URL { support.appendingPathComponent("Devices/ios6", isDirectory: true) }
    var rustDataDirectory: URL { support.appendingPathComponent("RustDevice-ios6", isDirectory: true) }
    private(set) var runsHome = false

    @MainActor func putAway() {
        guard let rustGuest else { return }
        if preferencesTask == .invalid {
            preferencesTask = UIApplication.shared.beginBackgroundTask(withName: "Save guest preferences") { [weak self] in
                self?.endPreferencesTask()
            }
        }
        let task = preferencesTask
        rustGuest.setActive(false) { [weak self] in
            guard let self, self.preferencesTask == task else { return }
            self.endPreferencesTask()
        }
    }

    @MainActor private func endPreferencesTask() {
        guard preferencesTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(preferencesTask)
        preferencesTask = .invalid
    }

    @MainActor func takeUp() {
        IOSJIT.shared.refresh()
        rustGuest?.setActive(true)
    }

    func setSound(_ enabled: Bool) {
        rustGuest?.setSound(enabled)
    }

    func setNetwork(_ enabled: Bool) {
        rustGuest?.setNetwork(enabled)
    }

    /// Whether to show `NetworkHint`, once per launch.
    @Published var showsNetworkHint = false
    private var toldAboutNetwork = false

    @MainActor private func guestTriedNetwork() {
        guard !toldAboutNetwork else { return }
        toldAboutNetwork = true
        DiagnosticLog.write("iOS 6 tried to use the network while Guest network access was off")
        showsNetworkHint = true
        Task { @MainActor in
            try? await Task.sleep(nanoseconds: 6_000_000_000)
            self.showsNetworkHint = false
        }
    }

    @MainActor func start() {
        guard !started else { return }
        started = true
        try? FileManager.default.createDirectory(at: support, withIntermediateDirectories: true)
        try? FileManager.default.createDirectory(at: documents.appendingPathComponent("Apps"), withIntermediateDirectories: true)
        refreshFirmware()
        setenv("TMPDIR", NSTemporaryDirectory(), 1)
        NotificationCenter.default.addObserver(forName: UIApplication.didReceiveMemoryWarningNotification,
                                               object: nil, queue: .main) { [weak self] _ in
            DiagnosticLog.write("memory warning at \(DiagnosticLog.footprintMegabytes()) MB")
            self?.rustGuest?.releaseMemory()
        }
        for (name, event) in [(UIApplication.didEnterBackgroundNotification, "went to the background"),
                              (UIApplication.willEnterForegroundNotification, "came to the foreground"),
                              (UIApplication.willTerminateNotification, "is being closed")] {
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { _ in
                DiagnosticLog.write("PortQuarry \(event)")
            }
        }
        IOSJIT.shared.startDiagnostics(in: diagnosticsDirectory)
        IOSJIT.shared.refresh()
        CrashRecord.start(session: self)
        // No guest is running yet. Clear bundles left by a terminated session.
        let scratch = FileManager.default.temporaryDirectory
        let abandoned = (try? FileManager.default.contentsOfDirectory(at: scratch, includingPropertiesForKeys: nil)) ?? []
        DispatchQueue.global(qos: .utility).async {
            for item in abandoned where item.lastPathComponent.range(
                of: #"^portquarry-(app-[A-Za-z0-9]{6}|benchmark-[A-F0-9-]{36})$"#, options: .regularExpression
            ) != nil {
                try? FileManager.default.removeItem(at: item)
            }
        }
        if ProcessInfo.processInfo.environment["PQ_CAPTURE"] != nil {
            startCapture()
        }
        DiagnosticLog.startIfEnabled(session: self)
        phase = .idle
    }

    var diagnosticsDirectory: URL { documents.appendingPathComponent("Diagnostics", isDirectory: true) }

    /// For automated checks on devices: keeps the latest frame and a status file in Documents/Diagnostics.
    private func startCapture() {
        let files = FileManager.default
        try? files.createDirectory(at: diagnosticsDirectory, withIntermediateDirectories: true)
        let items = (try? files.contentsOfDirectory(at: diagnosticsDirectory, includingPropertiesForKeys: nil)) ?? []
        for item in items where item.lastPathComponent.hasPrefix("step-") && item.pathExtension == "png" {
            try? files.removeItem(at: item)
        }
        setenv("PQ_GUEST_LOG", diagnosticsDirectory.appendingPathComponent("guest.log").path, 1)
        let benchmarking = ProcessInfo.processInfo.environment["PQ_BENCHMARK"] == "1"
        if benchmarking {
            let audioLog = diagnosticsDirectory.appendingPathComponent("openal.csv")
            try? files.removeItem(at: audioLog)
            try? files.removeItem(at: diagnosticsDirectory.appendingPathComponent("benchmark.json"))
            setenv("PQ_OPENAL_BENCHMARK", audioLog.path, 1)
        }
        let token = ProcessInfo.processInfo.environment["PQ_CAPTURE_TOKEN"] ?? ""
        photosAtCaptureStart = cameraPhotoFiles()
        captureTimer = Timer.scheduledTimer(withTimeInterval: 1.5, repeats: true) { [weak self] _ in
            guard let self else { return }
            var phase = "idle"
            switch self.phase {
            case .starting: phase = "starting"
            case .idle: phase = "idle"
            case .importing(let progress): phase = "importing \(Int(progress * 100))%"
            case .installing(let label, let progress): phase = "installing \(label) \(Int(progress * 100))%"
            case .running(let title): phase = "running \(title)"
            case .failed(let message): phase = "failed \(message)"
            }
            switch FirmwareInstaller.shared.stage {
            case .idle: break
            case .downloading(let progress): phase = "downloading \(Int(progress * 100))%"
            case .lookingUpKey: phase = "looking up key"
            case .needsKey(let reason): phase = "needs key \(reason)"
            case .failed(let message): phase = "failed \(message)"
            }
            // Processor time of the whole app since the last sample, as a share of one core.
            var usage = rusage()
            getrusage(RUSAGE_SELF, &usage)
            let spent = Double(usage.ru_utime.tv_sec + usage.ru_stime.tv_sec)
                + Double(usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) / 1_000_000
            let now = Date().timeIntervalSince1970
            let load = self.lastSample.map { (spent - $0.spent) / max(now - $0.time, 0.001) } ?? 0
            self.lastSample = (now, spent)
            var memory = task_vm_info_data_t()
            var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
            let result = withUnsafeMutablePointer(to: &memory) {
                $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                    task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
                }
            }
            let footprint = result == KERN_SUCCESS ? Int(memory.phys_footprint >> 20) : 0
            let savedFrame = !self.recordingBenchmark && self.saveCapture("frame.png")
            let photos = self.cameraPhotoFiles().subtracting(self.photosAtCaptureStart)
            var played = [CChar](repeating: 0, count: 512)
            #if !targetEnvironment(simulator)
            pq_guest_audio_summary(&played, played.count)
            #endif
            let audio = AVAudioSession.sharedInstance()
            let route = audio.currentRoute.outputs.map { $0.portType.rawValue }.joined(separator: ", ")
            let status: [String: Any] = ["phase": phase, "fps": self.framesPerSecond, "frames": self.totalFrames,
                                         "peak_fps": self.peakFramesPerSecond, "cpu": Int((load * 100).rounded()),
                                         "memory_mb": footprint, "firmware": self.firmware?.path ?? "", "time": now,
                                         "token": token, "rust": self.rustGuest != nil, "frame_saved": savedFrame,
                                         "script_done": self.completedScript, "script_error": self.scriptError ?? "",
                                         "script_timings_ms": self.scriptTimings,
                                         "jit_allowed": IOSJIT.available,
                                         "jit_active": self.jitActive,
                                         "audio_played": String(cString: played),
                                         "audio_output": "\(route), volume \(audio.outputVolume)",
                                         "removal_requested": self.requestedRemoval?.lastPathComponent ?? "",
                                         "camera_frames": self.rustGuest?.cameraFrames ?? 0,
                                         "new_jpegs": photos.filter(Self.isCompleteJPEG).count]
            if let data = try? JSONSerialization.data(withJSONObject: status) {
                try? data.write(to: self.diagnosticsDirectory.appendingPathComponent("status.json"), options: .atomic)
            }
        }
    }

    private func saveCapture(_ name: String) -> Bool {
        guard let image else { return false }
        let data = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(data, UTType.png.identifier as CFString, 1, nil) else {
            return false
        }
        CGImageDestinationAddImage(destination, image, nil)
        guard CGImageDestinationFinalize(destination) else { return false }
        do {
            try (data as Data).write(to: diagnosticsDirectory.appendingPathComponent(name), options: .atomic)
            return true
        } catch {
            return false
        }
    }

    private func cameraPhotoFiles() -> Set<URL> {
        let files = FileManager.default
        let dcim = rustDataDirectory.appendingPathComponent("mobile/Media/DCIM", isDirectory: true)
        let directories = (try? files.contentsOfDirectory(at: dcim, includingPropertiesForKeys: nil)) ?? []
        return Set(directories.filter { $0.lastPathComponent.hasSuffix("APPLE") }.flatMap {
            (try? files.contentsOfDirectory(at: $0, includingPropertiesForKeys: nil)) ?? []
        }.filter { $0.lastPathComponent.hasPrefix("IMG_") && $0.pathExtension.lowercased() == "jpg" })
    }

    private static func isCompleteJPEG(_ url: URL) -> Bool {
        guard let file = try? FileHandle(forReadingFrom: url) else { return false }
        defer { try? file.close() }
        do {
            guard try file.read(upToCount: 3) == Data([0xff, 0xd8, 0xff]) else { return false }
            let size = try file.seekToEnd()
            guard size >= 4_000 else { return false }
            try file.seek(toOffset: size - 2)
            return try file.read(upToCount: 2) == Data([0xff, 0xd9])
        } catch {
            return false
        }
    }

    /// Plays scripted input such as "wait:8;tap:87,366;home", for automated checks.
    func runScript(_ script: String, network: Bool, sound: Bool) {
        DispatchQueue.global(qos: .userInitiated).async {
            var marked = ProcessInfo.processInfo.systemUptime
            let touch = { (phase: String, x: Int, y: Int) in
                DispatchQueue.main.sync { self.touch(phase, x: CGFloat(x), y: CGFloat(y)) }
            }
            for step in script.split(separator: ";") {
                let parts = step.split(separator: ":", maxSplits: 1).map(String.init)
                switch parts.first {
                case "wait":
                    Thread.sleep(forTimeInterval: Double(parts.last ?? "1") ?? 1)
                case "mark":
                    marked = ProcessInfo.processInfo.systemUptime
                case "benchmark":
                    guard parts.count == 2, ProcessInfo.processInfo.environment["PQ_BENCHMARK"] == "1" else { continue }
                    let label = parts[1]
                    DispatchQueue.main.sync {
                        self.benchmarkMarks[label] = Date().timeIntervalSince1970
                        self.recordingBenchmark = label != "end"
                        if label == "end" {
                            let result: [String: Any] = ["marks": self.benchmarkMarks, "frames": self.benchmarkFrames,
                                                         "touches": self.benchmarkTouches, "changes": self.benchmarkChanges,
                                                         "cpu": self.benchmarkCPU]
                            do {
                                let data = try JSONSerialization.data(withJSONObject: result)
                                try data.write(to: self.diagnosticsDirectory.appendingPathComponent("benchmark.json"), options: .atomic)
                            } catch {
                                self.scriptError = "Could not save benchmark results: \(error.localizedDescription)"
                            }
                        }
                    }
                case "wait-colors":
                    // A label, a timeout in seconds, and a sequence of x,y,RRGGBB,tolerance checks.
                    let values = (parts.last ?? "").split(separator: ",")
                    guard values.count >= 6, (values.count - 2).isMultiple(of: 4),
                          let seconds = Double(values[1]), (0...90).contains(seconds) else { continue }
                    let samples = stride(from: 2, to: values.count, by: 4).compactMap { index -> (Int, Int, UInt32, Int)? in
                        guard let x = Int(values[index]), let y = Int(values[index + 1]),
                              let rgb = UInt32(values[index + 2], radix: 16),
                              let tolerance = Int(values[index + 3]), (0...255).contains(tolerance) else { return nil }
                        return (x, y, rgb, tolerance)
                    }
                    guard samples.count == (values.count - 2) / 4 else { continue }
                    let label = String(values[0])
                    let deadline = ProcessInfo.processInfo.systemUptime + seconds
                    var matched = false
                    var previous: CGImage?
                    while ProcessInfo.processInfo.systemUptime < deadline {
                        if let frame = DispatchQueue.main.sync(execute: { self.image }), previous !== frame {
                            previous = frame
                            if Self.matchesColors(frame, samples) { matched = true; break }
                        }
                        Thread.sleep(forTimeInterval: 0.04)
                    }
                    guard matched else {
                        DispatchQueue.main.async {
                            self.scriptError = "Timed out waiting for \(label)."
                            self.completedScript = true
                        }
                        return
                    }
                    let elapsed = Int((ProcessInfo.processInfo.systemUptime - marked) * 1000)
                    DispatchQueue.main.sync { self.scriptTimings[label] = elapsed }
                case "shortcut":
                    guard parts.count == 2 else { continue }
                    let arguments = parts[1].split(separator: ",", maxSplits: 2).map(String.init)
                    guard let identifier = arguments.first else { continue }
                    let network = arguments.count > 1 && arguments[1] == "network"
                    let url = arguments.count == 3 ? arguments[2] : nil
                    DispatchQueue.main.sync {
                        self.openSystemShortcut(identifier, title: identifier, network: network, url: url)
                    }
                case "wait-frame":
                    let timeout = min(90, max(0, Double(parts.last ?? "") ?? 45))
                    let deadline = ProcessInfo.processInfo.systemUptime + timeout
                    while ProcessInfo.processInfo.systemUptime < deadline {
                        if DispatchQueue.main.sync(execute: { self.image != nil }) { break }
                        Thread.sleep(forTimeInterval: 0.1)
                    }
                    if !DispatchQueue.main.sync(execute: { self.image != nil }) {
                        DispatchQueue.main.async { self.scriptError = "The guest did not draw its first frame." }
                        return
                    }
                case "uninstall":
                    // Exercise the same confirmation actions against the explicitly selected QA app.
                    let values = (parts.last ?? "").split(separator: ",")
                    guard values.count == 2, values[1] == "cancel" || values[1] == "remove" else { continue }
                    let name = String(values[0])
                    let remove = values[1] == "remove"
                    let deadline = ProcessInfo.processInfo.systemUptime + 20
                    var verified = false
                    while ProcessInfo.processInfo.systemUptime < deadline {
                        let outcome: Bool? = DispatchQueue.main.sync {
                            guard self.captureTimer != nil, let fixture = self.automationApplication,
                                  let application = self.requestedRemoval, application.lastPathComponent == name,
                                  application.resolvingSymlinksInPath() == fixture.resolvingSymlinksInPath()
                            else { return nil }
                            if remove {
                                self.confirmApplicationRemoval(application, network: network, sound: sound)
                            } else {
                                self.cancelApplicationRemoval()
                            }
                            return FileManager.default.fileExists(atPath: application.path) != remove
                        }
                        if let outcome { verified = outcome; break }
                        Thread.sleep(forTimeInterval: 0.1)
                    }
                    guard verified else {
                        DispatchQueue.main.async {
                            self.scriptError = "Could not verify \(remove ? "removal" : "cancellation") for \(name)."
                            self.completedScript = true
                        }
                        return
                    }
                    let elapsed = Int((ProcessInfo.processInfo.systemUptime - marked) * 1000)
                    DispatchQueue.main.sync { self.scriptTimings[remove ? "uninstall-removed" : "uninstall-cancelled"] = elapsed }
                case "app":
                    // app:add,NAME imports tmp/NAME as the file picker would; app:remove,NAME removes Apps/NAME.
                    let values = (parts.last ?? "").split(separator: ",", maxSplits: 1).map(String.init)
                    guard values.count == 2, ["add", "remove"].contains(values[0]),
                          !values[1].contains("/"), values[1].lowercased().hasSuffix(".ipa") else { continue }
                    let failure: String? = DispatchQueue.main.sync {
                        do {
                            if values[0] == "add" {
                                let source = FileManager.default.temporaryDirectory.appendingPathComponent(values[1])
                                try self.addApplication(source)
                            } else {
                                let application = self.documents.appendingPathComponent("Apps").appendingPathComponent(values[1])
                                try self.removeApplication(application, network: network, sound: sound)
                            }
                            return nil
                        } catch {
                            return error.localizedDescription
                        }
                    }
                    DispatchQueue.main.sync {
                        self.scriptTimings["app-\(values[0])"] = Int((ProcessInfo.processInfo.systemUptime - marked) * 1000)
                    }
                    if let failure {
                        DispatchQueue.main.async {
                            self.scriptError = "Could not \(values[0]) \(values[1]): \(failure)"
                            self.completedScript = true
                        }
                        return
                    }
                case "capture":
                    let label = parts.last ?? ""
                    guard !label.isEmpty, label.utf8.count <= 32, label.utf8.allSatisfy({
                        (97...122).contains($0) || (48...57).contains($0) || $0 == 45
                    }) else { continue }
                    DispatchQueue.main.sync {
                        if self.captureTimer != nil && !self.saveCapture("step-\(label).png") {
                            self.scriptError = "Could not capture \(label)."
                        }
                    }
                case "finger":
                    // finger:id,down|move|up,x,y drives one of several fingers down at once.
                    let values = (parts.last ?? "").split(separator: ",").map(String.init)
                    guard values.count == 4, let id = UInt32(values[0]), ["down", "move", "up"].contains(values[1]),
                          let x = Int(values[2]), let y = Int(values[3]) else { continue }
                    DispatchQueue.main.sync { self.touch(values[1], finger: id, x: CGFloat(x), y: CGFloat(y)) }
                case "tap":
                    let point = (parts.last ?? "").split(separator: ",").compactMap { Int($0) }
                    guard point.count == 2 || point.count == 3 else { continue }
                    // A third value holds the test touch for that many milliseconds.
                    let hold = point.count == 3 ? Double(point[2]) / 1000 : 0.15
                    guard (0...10).contains(hold) else { continue }
                    touch("down", point[0], point[1])
                    Thread.sleep(forTimeInterval: hold)
                    touch("up", point[0], point[1])
                case "swipe":
                    // An optional fifth value sets the gesture duration in milliseconds.
                    let values = (parts.last ?? "").split(separator: ",").compactMap { Int($0) }
                    guard values.count == 4 || values.count == 5 else { continue }
                    let timed = values.count == 5
                    let duration = timed ? Double(values[4]) / 1000 : 106.0 / 60
                    guard (0.05...10).contains(duration) else { continue }
                    let steps = max(1, Int((duration * 60).rounded()))
                    touch("down", values[0], values[1])
                    if !timed { Thread.sleep(forTimeInterval: 0.16) }
                    let began = Date()
                    for step in 1...steps {
                        if timed { Thread.sleep(until: began.addingTimeInterval(duration * Double(step) / Double(steps))) }
                        // Preserve fractional points like UITouch. Rounding to whole points
                        // here turns a slow pan into several frames at the same position.
                        let fraction = CGFloat(step) / CGFloat(steps)
                        let x = CGFloat(values[0]) + (CGFloat(values[2]) - CGFloat(values[0])) * fraction
                        let y = CGFloat(values[1]) + (CGFloat(values[3]) - CGFloat(values[1])) * fraction
                        DispatchQueue.main.sync { self.touch("move", x: x, y: y) }
                        if !timed { Thread.sleep(until: began.addingTimeInterval(Double(step) / 60)) }
                    }
                    if !timed { Thread.sleep(forTimeInterval: 0.6) }
                    touch("up", values[2], values[3])
                case "away":
                    // As when the app goes to the background and comes back: away, then back.
                    DispatchQueue.main.sync { self.putAway() }
                case "back":
                    DispatchQueue.main.sync { self.takeUp() }
                case "home":
                    self.returnHome()
                default:
                    break
                }
            }
            DispatchQueue.main.async { self.completedScript = true }
        }
    }

    private static func matchesColors(_ frame: CGImage, _ samples: [(Int, Int, UInt32, Int)]) -> Bool {
        guard frame.bitsPerPixel == 32, frame.bitmapInfo.contains(.byteOrder32Little),
              let data = frame.dataProvider?.data, let bytes = CFDataGetBytePtr(data),
              CFDataGetLength(data) >= frame.bytesPerRow * frame.height else { return false }
        return samples.allSatisfy { x, y, rgb, tolerance in
            guard (0..<frame.width).contains(x), (0..<frame.height).contains(y) else { return false }
            let offset = y * frame.bytesPerRow + x * 4
            return (0..<3).allSatisfy { channel in
                abs(Int(bytes[offset + channel]) - Int((rgb >> (channel * 8)) & 255)) <= tolerance
            }
        }
    }

    /// A firmware root is a directory that holds the system version property list.
    func refreshFirmware() {
        let environment = ProcessInfo.processInfo.environment
        var candidates = [firmwareDirectory]
        if let importedFirmware { candidates.insert(importedFirmware, at: 0) }
        if let path = environment["PQ_FIRMWARE_ROOT"] { candidates.insert(URL(fileURLWithPath: path), at: 0) }
        firmware = candidates.first {
            FileManager.default.fileExists(atPath: $0.appendingPathComponent("System/Library/CoreServices/SystemVersion.plist").path)
        }
    }

    /// Firmware installed before 0.5.34 left out the keyboards for languages other than English and
    /// Chinese (and before 0.5.33 Chinese too, which iOS 6 needs to type at all once its language is
    /// Chinese). The Japanese keyboard is one of those newly kept.
    static func hasAllKeyboards(_ firmware: URL) -> Bool {
        FileManager.default.fileExists(atPath: firmware.appendingPathComponent("System/Library/TextInput/TextInput_ja.bundle").path)
    }

    /// A firmware archive shipped inside the app; it is unpacked on first launch.
    var bundledFirmware: URL? {
        guard let directory = Bundle.main.resourceURL?.appendingPathComponent("firmware"),
              let items = try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
        else { return nil }
        return items.first { $0.lastPathComponent.contains(".tar") }
    }

    var firmwareArchives: [URL] {
        let items = (try? FileManager.default.contentsOfDirectory(at: documents, includingPropertiesForKeys: nil)) ?? []
        return items.filter { ["tar", "gz", "tgz", "zst", "xz"].contains($0.pathExtension.lowercased()) }.sorted { $0.path < $1.path }
    }

    private var automationApplication: URL? {
        guard let path = ProcessInfo.processInfo.environment["PQ_APP"] else { return nil }
        return path.hasPrefix("/") ? URL(fileURLWithPath: path) : documents.appendingPathComponent(path)
    }

    var applications: [URL] {
        var found: [URL] = []
        if let application = automationApplication, FileManager.default.fileExists(atPath: application.path) {
            found.append(application)
        }
        for directory in [documents, documents.appendingPathComponent("Apps")] {
            let items = (try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)) ?? []
            found += items.filter { ["ipa", "app"].contains($0.pathExtension.lowercased()) }.sorted { $0.path < $1.path }
        }
        return found + includedGames
    }

    /// Games that come with PortQuarry, built from `games/` in the repository; they cannot be removed.
    var includedGames: [URL] {
        (Bundle.main.urls(forResourcesWithExtension: "ipa", subdirectory: "Games") ?? []).sorted { $0.path < $1.path }
    }

    func isIncluded(_ application: URL) -> Bool {
        includedGames.contains(application)
    }

    /// The original lock screen and Home screen; apps open from their icons.
    func runHome(network: Bool, sound: Bool) {
        guard !isChangingAppData, let firmware else { return }
        image = nil
        runsHome = true
        homeNetwork = network
        runRustGuest(firmware, source: .home(applications, documents: documents, network: network),
                     title: "iOS 6", sound: sound)
    }

    /// Whether the running Home screen was started with networking.
    private var homeNetwork = false

    func runSettings(network: Bool) {
        guard !isChangingAppData, let firmware else { return }
        image = nil
        runsHome = false
        runRustGuest(firmware, source: .executable("/Applications/Preferences.app/Preferences", network: network), title: "Settings")
    }

    func runSystemApp(_ identifier: String, title: String, network: Bool, url: String? = nil) {
        guard !isChangingAppData, let firmware else { return }
        image = nil
        runsHome = false
        runRustGuest(firmware, source: .systemApp(identifier, network: network, url: url), title: title)
    }

    func openSystemShortcut(_ identifier: String, title: String, network: Bool, url: String? = nil) {
        if runsHome, let rustGuest {
            rustGuest.openShortcut(identifier, network: network, url: url) { [weak self] error in
                self?.shortcutError = error
            }
        } else {
            switchTo {
                self.runSystemApp(identifier, title: title, network: network, url: url)
            }
        }
    }

    func runApplication(_ url: URL, network: Bool, sound: Bool) {
        guard !isChangingAppData, let firmware else { return }
        image = nil
        runsHome = false
        let isBuzzBee = url.lastPathComponent == "BuzzBee.ipa" && isIncluded(url)
        let title = url.deletingPathExtension().lastPathComponent
        let autoplay = isBuzzBee && ProcessInfo.processInfo.environment["PQ_AUTOPLAY"] == "buzzbee"
        runRustGuest(firmware, source: .application(url, network: network, autoplay: autoplay, continuous: isBuzzBee), title: title, sound: sound)
    }

    private func runRustGuest(_ firmware: URL, source: RustGuest.Source, title: String, sound: Bool = false) {
        requestedRemoval = nil
        jitActive = false
        let guest = RustGuest(sound: sound) { [weak self] pixels, width, height, owner, jitActive in
            guard let self else { pq_guest_release_frame(owner); return }
            self.receiveRustFrame(pixels, width: width, height: height, owner: owner, jitActive: jitActive)
        }
        guest.networkBlocked = { [weak self] in self?.guestTriedNetwork() }
        rustGuest = guest
        phase = .running(title)
        Task { @MainActor in MotionFeed.shared.start() }
        let benchmarkData = captureTimer != nil && ProcessInfo.processInfo.environment["PQ_BENCHMARK"] == "1"
            ? FileManager.default.temporaryDirectory.appendingPathComponent("portquarry-benchmark-\(UUID())")
            : nil
        let data = benchmarkData ?? rustDataDirectory
        let legacyData = benchmarkData ?? legacyDataDirectory
        guest.start(firmware: firmware, data: data, legacyData: legacyData, source: source) {
            [weak self, weak guest] application in
            guard let self, let guest, self.rustGuest === guest, self.isRemovableApplication(application) else { return }
            self.requestedRemoval = application
        } finished: { [weak self] error in
            if let benchmarkData { try? FileManager.default.removeItem(at: benchmarkData) }
            guard let self else { return }
            MotionFeed.shared.stop()
            self.endPreferencesTask()
            self.rustGuest = nil
            self.jitActive = false
            let start = self.pendingStart
            self.pendingStart = nil
            self.phase = error.map(Phase.failed) ?? .idle
            start?()
        }
    }

    /// Access to an archive picked from outside the app's container, held while it is unpacked.
    private var scopedArchive: URL?

    /// Unpacks an archive chosen in the system file picker, wherever it lives.
    func importPickedFirmware(_ archive: URL) {
        if archive.startAccessingSecurityScopedResource() { scopedArchive = archive }
        importFirmware(archive)
    }

    /// Copies a picked .ipa into Documents/Apps so it stays available.
    func addApplication(_ source: URL) throws {
        let target = try Self.copyApplication(source, into: documents, moving: false)
        objectWillChange.send()
        changeRunningHome(.install(target, documents: documents))
    }

    /// Adds an .ipa chosen in the file picker or opened from another app without holding up the
    /// interface; Settings shows the progress and any error. `moving` takes a temporary copy
    /// (from the picker or Documents/Inbox) instead of copying it again.
    func addApplicationInBackground(_ source: URL, moving: Bool) {
        let documents = documents
        applicationError = nil
        addingApplication = source.deletingPathExtension().lastPathComponent
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let result = Result { try Self.copyApplication(source, into: documents, moving: moving) }
            DispatchQueue.main.async {
                guard let self else { return }
                self.addingApplication = nil
                switch result {
                case .success(let target):
                    self.objectWillChange.send()
                    self.changeRunningHome(.install(target, documents: documents))
                case .failure(let error):
                    NSLog("PortQuarry: adding %@ failed: %@", source.lastPathComponent, error.localizedDescription)
                    self.applicationError = error.localizedDescription
                }
            }
        }
    }

    /// An .ipa opened in PortQuarry from Files, Safari or another app. iOS hands over either a copy
    /// in Documents/Inbox, which is moved, or the original in place, which is copied.
    func openApplicationFile(_ url: URL) {
        guard url.isFileURL, ["ipa", "app"].contains(url.pathExtension.lowercased()) else { return }
        let path = url.resolvingSymlinksInPath().path
        let ownCopies = [documents.appendingPathComponent("Inbox"), FileManager.default.temporaryDirectory]
            .map { $0.resolvingSymlinksInPath().path + "/" }
        addApplicationInBackground(url, moving: ownCopies.contains { path.hasPrefix($0) })
    }

    private struct ApplicationFileError: LocalizedError {
        let errorDescription: String?
    }

    /// Puts an app into Documents/Apps as NAME.ipa. Files without the .ipa extension (as Safari or
    /// a chat app may save them) are taken when they are zip archives, which every .ipa is.
    private static func copyApplication(_ source: URL, into documents: URL, moving: Bool) throws -> URL {
        let scoped = source.startAccessingSecurityScopedResource()
        defer { if scoped { source.stopAccessingSecurityScopedResource() } }
        let manager = FileManager.default
        // Coordinated reading makes the provider download a file that is only in iCloud or elsewhere.
        var coordinationError: NSError?
        var result: Result<URL, Error> = .failure(CocoaError(.fileReadUnknown))
        NSFileCoordinator().coordinate(readingItemAt: source, options: [], error: &coordinationError) { readable in
            result = Result {
                let name = try applicationFileName(readable)
                let directory = documents.appendingPathComponent("Apps", isDirectory: true)
                try manager.createDirectory(at: directory, withIntermediateDirectories: true)
                let target = directory.appendingPathComponent(name)
                // Copy beside the target first, so a failed copy leaves an app of the same name in place.
                let partial = directory.appendingPathComponent(".\(UUID().uuidString).partial")
                defer { try? manager.removeItem(at: partial) }
                try manager.copyItem(at: readable, to: partial)
                if target.pathExtension == "ipa" {
                    var error = [CChar](repeating: 0, count: 1024)
                    guard pq_validate_ipa(partial.path, &error, error.count) else {
                        throw ApplicationFileError(errorDescription: String(cString: error))
                    }
                }
                if manager.fileExists(atPath: target.path) {
                    _ = try manager.replaceItemAt(target, withItemAt: partial)
                } else {
                    try manager.moveItem(at: partial, to: target)
                }
                return target
            }
        }
        if let coordinationError { throw coordinationError }
        let installed = try result.get()
        if moving { try? manager.removeItem(at: source) }
        return installed
    }

    private static func applicationFileName(_ file: URL) throws -> String {
        let stem = file.deletingPathExtension().lastPathComponent
        let fileExtension = file.pathExtension.lowercased()
        if fileExtension == "ipa" || fileExtension == "app" { return "\(stem).\(fileExtension)" }
        let handle = try FileHandle(forReadingFrom: file)
        defer { try? handle.close() }
        if handle.readData(ofLength: 4) == Data([0x50, 0x4B, 0x03, 0x04]) {
            return "\(fileExtension == "zip" ? stem : file.lastPathComponent).ipa"
        }
        throw ApplicationFileError(errorDescription: LF("%@ is not an .ipa file.", file.lastPathComponent))
    }

    /// Shows an added or removed app on the running Home screen at once, as iOS does.
    /// If the guest cannot, the Home screen starts again with the current apps.
    private func changeRunningHome(_ change: RustGuest.ApplicationChange) {
        guard runsHome, case .running = phase, let rustGuest else { return }
        let sound = rustGuest.playsSound
        rustGuest.changeApplication(change) { [weak self, weak rustGuest] reason in
            guard let self, let rustGuest, self.rustGuest === rustGuest, self.runsHome else { return }
            NSLog("PortQuarry: live app change failed: %@", reason)
            let network = self.homeNetwork
            self.switchTo { [weak self] in self?.runHome(network: network, sound: sound) }
        }
    }

    func isRemovableApplication(_ application: URL) -> Bool {
        let parent = application.deletingLastPathComponent().resolvingSymlinksInPath().path
        let root = documents.resolvingSymlinksInPath().path
        return application.isFileURL
            && ["ipa", "app"].contains(application.pathExtension.lowercased())
            && (parent == root || parent == root + "/Apps")
    }

    func removeApplication(_ application: URL, network: Bool, sound: Bool) throws {
        guard isRemovableApplication(application) else { throw CocoaError(.fileWriteNoPermission) }
        try FileManager.default.removeItem(at: application)
        objectWillChange.send()
        changeRunningHome(.uninstall(application))
    }

    func confirmApplicationRemoval(_ application: URL, network: Bool, sound: Bool) {
        cancelApplicationRemoval()
        do {
            try removeApplication(application, network: network, sound: sound)
        } catch {
            removalError = error.localizedDescription
        }
    }

    func cancelApplicationRemoval() {
        requestedRemoval = nil
    }

    private func releaseArchive() {
        scopedArchive?.stopAccessingSecurityScopedResource()
        scopedArchive = nil
    }

    /// IPSW files that the user put into Documents.
    var firmwarePackages: [URL] {
        let items = (try? FileManager.default.contentsOfDirectory(at: documents, includingPropertiesForKeys: nil)) ?? []
        return items.filter { $0.pathExtension.lowercased() == "ipsw" }.sorted { $0.path < $1.path }
    }

    /// Verifies, decrypts and unpacks an IPSW into a new firmware generation.
    func installFirmware(package: URL, key: String, removeWhenDone: Bool) {
        if package.startAccessingSecurityScopedResource() { scopedArchive = package }
        phase = .installing(L("Checking the download"), 0)
        installGeneration { [weak self] destination in
            let failure = RustFirmwareImport.installIpsw(package, key: key, into: destination) { [weak self] label, fraction in
                DispatchQueue.main.async { self?.phase = .installing(label, fraction) }
            }
            if removeWhenDone, failure == nil || failure?.damagedDownload == true {
                try? FileManager.default.removeItem(at: package)
            }
            return failure?.message
        }
    }

    func importFirmware(_ archive: URL) {
        phase = .importing(0)
        installGeneration { [weak self] destination in
            RustFirmwareImport.install(archive, into: destination) { [weak self] fraction in
                DispatchQueue.main.async { self?.phase = .importing(fraction) }
            }
        }
    }

    private func installGeneration(_ install: @escaping (URL) -> String?) {
        let previous = importedFirmware
        let identifier = UUID()
        let destination = firmwareGeneration(identifier)
        let base = firmwareImportBase
        firmwareError = nil
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let error: String?
            do {
                try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
                error = install(destination)
            } catch let failure {
                error = failure.localizedDescription
            }
            DispatchQueue.main.async {
                guard let self else { return }
                self.releaseArchive()
                if let error {
                    // The previous generation is still selected; drop what was half unpacked.
                    DispatchQueue.global(qos: .utility).async { try? FileManager.default.removeItem(at: destination) }
                    self.firmwareError = error
                    self.phase = .failed(error)
                    return
                }
                do {
                    try identifier.uuidString.write(to: self.firmwareSelection, atomically: true, encoding: .utf8)
                } catch {
                    DispatchQueue.global(qos: .utility).async { try? FileManager.default.removeItem(at: destination) }
                    self.phase = .failed(error.localizedDescription)
                    return
                }
                self.refreshFirmware()
                self.phase = .idle
                if let previous {
                    DispatchQueue.global(qos: .utility).async { try? FileManager.default.removeItem(at: previous) }
                }
            }
        }
    }

    @Published private(set) var isChangingAppData = false
    /// What whole-device transfer is running, shown next to the backup controls in Settings.
    @Published private(set) var backupStatus: String?

    func readAppData(_ read: @escaping () -> Void) {
        if rustGuest?.readAppData(read) != true {
            DispatchQueue.global(qos: .userInitiated).async { read() }
        }
    }

    func fileOperation(writing: Bool, network: Bool, sound: Bool,
                       work: @escaping () throws -> [String], finished: @escaping (Result<[String], Error>) -> Void) {
        guard !isChangingAppData, !hasPendingStart else {
            finished(.failure(AppDataError(L("iOS 6 is busy"))))
            return
        }
        let restart = writing && rustGuest != nil
        isChangingAppData = true
        let run = {
            let result = Result { try work() }
            DispatchQueue.main.async {
                self.isChangingAppData = false
                if restart { self.runHome(network: network, sound: sound) }
                finished(result)
            }
        }
        if writing {
            afterGuestStops { DispatchQueue.global(qos: .userInitiated).async { run() } }
        } else {
            readAppData(run)
        }
    }

    func changeAppData(_ action: AppDataAction, identifier: String, network: Bool, sound: Bool,
                       finished: @escaping (Result<String, AppDataError>) -> Void) {
        guard !isChangingAppData, !hasPendingStart else {
            finished(.failure(AppDataError(L("iOS 6 is busy"))))
            return
        }
        let restart = action != .export && rustGuest != nil
        let volume = rustDataDirectory.path
        let storage = documents.path
        isChangingAppData = true
        let work = {
            var output = [CChar](repeating: 0, count: Int(PATH_MAX))
            let success = pq_app_data_change(action.rawValue, volume, storage, identifier, &output, output.count)
            let message = String(cString: output)
            DispatchQueue.main.async {
                self.isChangingAppData = false
                if restart { self.runHome(network: network, sound: sound) }
                finished(success ? .success(message) : .failure(AppDataError(message)))
            }
        }
        if action == .export {
            readAppData(work)
        } else {
            // Wait for RustGuest to close both Home and any suspended application.
            afterGuestStops { DispatchQueue.global(qos: .userInitiated).async { work() } }
        }
    }

    /// Writes every iOS 6 record and imported app archive into one file in the temporary
    /// directory. The running guest is stopped first and started again when the backup is done.
    func exportEverything(network: Bool, sound: Bool,
                          finished: @escaping (Result<URL, AppDataError>) -> Void) {
        guard !isChangingAppData, !hasPendingStart else {
            finished(.failure(AppDataError(L("iOS 6 is busy"))))
            return
        }
        let restart = rustGuest != nil
        let volume = rustDataDirectory.path
        let documents = self.documents.path
        let version = Report.version
        isChangingAppData = true
        backupStatus = L("Exporting all records…")
        afterGuestStops {
            DispatchQueue.global(qos: .userInitiated).async {
                let directory = FileManager.default.temporaryDirectory
                let formatter = DateFormatter()
                formatter.locale = Locale(identifier: "en_US_POSIX")
                formatter.dateFormat = "yyyyMMdd-HHmmss"
                let output = directory.appendingPathComponent(
                    "PortQuarry-backup-\(formatter.string(from: Date())).pqbackup")
                if let previous = try? FileManager.default.contentsOfDirectory(
                    at: directory, includingPropertiesForKeys: nil) {
                    for url in previous where url.lastPathComponent.hasPrefix("PortQuarry-backup-")
                        && url.pathExtension == "pqbackup" {
                        try? FileManager.default.removeItem(at: url)
                    }
                }
                try? FileManager.default.removeItem(at: output)
                var message = [CChar](repeating: 0, count: 4096)
                let success = output.path.withCString { destination in
                    volume.withCString { volume in
                        documents.withCString { documents in
                            version.withCString { version in
                                pq_guest_backup_export(volume, documents, destination, version,
                                                       &message, message.count)
                            }
                        }
                    }
                }
                if !success { try? FileManager.default.removeItem(at: output) }
                let detail = String(cString: message)
                DispatchQueue.main.async {
                    self.isChangingAppData = false
                    self.backupStatus = nil
                    if restart { self.runHome(network: network, sound: sound) }
                    if success {
                        finished(.success(output))
                    } else {
                        finished(.failure(AppDataError(detail.isEmpty
                            ? L("The backup could not be written") : detail)))
                    }
                }
            }
        }
    }

    /// Replaces every iOS 6 record and imported app with `archive`. The complete archive is
    /// checked before anything is replaced, and the running guest is started again afterwards.
    func importEverything(from archive: URL, network: Bool, sound: Bool,
                          finished: @escaping (Result<String, AppDataError>) -> Void) {
        guard !isChangingAppData, !hasPendingStart else {
            finished(.failure(AppDataError(L("iOS 6 is busy"))))
            return
        }
        let restart = rustGuest != nil
        let volume = rustDataDirectory.path
        let documents = self.documents.path
        isChangingAppData = true
        backupStatus = L("Importing all records…")
        afterGuestStops {
            DispatchQueue.global(qos: .userInitiated).async {
                let scoped = archive.startAccessingSecurityScopedResource()
                defer { if scoped { archive.stopAccessingSecurityScopedResource() } }
                var message = [CChar](repeating: 0, count: 4096)
                let success = archive.path.withCString { source in
                    volume.withCString { volume in
                        documents.withCString { documents in
                            pq_guest_backup_import(volume, documents, source, &message, message.count)
                        }
                    }
                }
                let detail = String(cString: message)
                DispatchQueue.main.async {
                    self.isChangingAppData = false
                    self.backupStatus = nil
                    self.requestedRemoval = nil
                    self.objectWillChange.send()
                    if restart { self.runHome(network: network, sound: sound) }
                    if success {
                        finished(.success(detail))
                    } else {
                        finished(.failure(AppDataError(detail.isEmpty
                            ? L("The backup could not be read") : detail)))
                    }
                }
            }
        }
    }

    func stop() {
        rustGuest?.stop()
    }

    private var pendingStart: (() -> Void)?
    var hasPendingStart: Bool { pendingStart != nil }

    /// Starts something else: a running guest is stopped first, and `start` runs once it has.
    func switchTo(_ start: @escaping () -> Void) {
        guard !isChangingAppData else { return }
        afterGuestStops(start)
    }

    private func afterGuestStops(_ start: @escaping () -> Void) {
        if rustGuest != nil {
            pendingStart = start
            stop()
        } else {
            start()
        }
    }

    func touch(_ phase: String, finger: UInt32 = 0, x: CGFloat, y: CGFloat, at eventTime: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        if recordingBenchmark {
            let codes: [String: Double] = ["down": 1, "move": 2, "up": 6, "cancel": 8]
            benchmarkTouches.append([eventTime, codes[phase] ?? 0, Double(x), Double(y)])
        }
        rustGuest?.touch(phase, finger: finger, x: x, y: y, at: eventTime)
    }

    /// Samples the picture below the status bar, whose clock changes by itself.
    private static func fingerprint(_ frame: CGImage) -> UInt64 {
        guard let data = frame.dataProvider?.data, let bytes = CFDataGetBytePtr(data) else { return 0 }
        var hash: UInt64 = 0xcbf2_9ce4_8422_2325
        for y in stride(from: frame.height / 16, to: frame.height, by: 3) {
            let row = UnsafeRawPointer(bytes + y * frame.bytesPerRow).assumingMemoryBound(to: UInt32.self)
            for x in stride(from: y % 5, to: frame.width, by: 5) {
                hash = (hash ^ UInt64(row[x])) &* 0x100_0000_01b3
            }
        }
        return hash
    }

    func returnHome() {
        rustGuest?.returnHome()
    }

    private func receiveRustFrame(_ pixels: UnsafeRawPointer, width: Int, height: Int,
                                  owner: UnsafeMutableRawPointer, jitActive: Bool) {
        let stride = width * 4
        guard let provider = CGDataProvider(dataInfo: owner, data: pixels, size: stride * height,
                                            releaseData: { owner, _, _ in pq_guest_release_frame(owner) }) else {
            pq_guest_release_frame(owner)
            return
        }
        let layout = CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue
        guard let frame = CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: stride,
                                  space: displayColorSpace, bitmapInfo: CGBitmapInfo(rawValue: layout),
                                  provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)
        else { return }
        let cpu = Double(clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID)) / 1e9
        if Self.presentsDirectly, let layer = directLayer {
            Self.present(frame, on: layer)
        }
        frameLock.lock()
        pendingFrame = (frame, jitActive, cpu)
        let schedule = !frameScheduled
        frameScheduled = true
        frameLock.unlock()
        guard schedule else { return }
        DispatchQueue.main.async {
            self.frameLock.lock()
            let latest = self.pendingFrame
            self.frameScheduled = false
            self.frameLock.unlock()
            guard let latest else { return }
            if self.jitActive != latest.jitActive { self.jitActive = latest.jitActive }
            self.image = latest.image
            if self.recordingBenchmark {
                self.benchmarkFrames.append(Date().timeIntervalSince1970)
                let fingerprint = Self.fingerprint(latest.image)
                if fingerprint != self.lastFingerprint {
                    self.lastFingerprint = fingerprint
                    self.benchmarkChanges.append(ProcessInfo.processInfo.systemUptime)
                    self.benchmarkCPU.append(latest.cpu)
                }
            }
            self.frameCount += 1
            self.totalFrames += 1
            let elapsed = Date().timeIntervalSince(self.frameWindow)
            if elapsed >= 1 {
                self.framesPerSecond = Int((Double(self.frameCount) / elapsed).rounded())
                self.peakFramesPerSecond = max(self.peakFramesPerSecond, self.framesPerSecond)
                self.frameCount = 0
                self.frameWindow = Date()
            }
        }
    }
}
