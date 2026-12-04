import AVFAudio
import Foundation
import OSLog

/// A dedicated worker owns the Rust interpreter and feeds it the host's input events.
final class RustGuest {
    private static let audioLog = Logger(subsystem: "dev.portquarry.ios", category: "audio")

    enum Source {
        case home([URL], documents: URL, network: Bool)
        case executable(String, network: Bool)
        case systemApp(String, network: Bool, url: String?)
        case application(URL, network: Bool, autoplay: Bool, continuous: Bool)
    }

    private struct Touch {
        let phase: UInt32
        let x: Float
        let y: Float
        let time: TimeInterval
    }

    private struct Shortcut {
        let identifier: String
        let network: Bool
        let url: String?
        let failed: (String) -> Void
    }

    private let lock = NSCondition()
    private var touches: [Touch] = []
    private var stopping = false
    private var returningHome = false
    private var pendingShortcut: Shortcut?
    private var active = true
    private var sound: Bool
    private var liveCameraFrames = 0
    private let frame: (UnsafeRawPointer, Int, Int, UnsafeMutableRawPointer, Bool) -> Void

    init(sound: Bool, frame: @escaping (UnsafeRawPointer, Int, Int, UnsafeMutableRawPointer, Bool) -> Void) {
        self.sound = sound
        self.frame = frame
    }

    func start(firmware: URL, data: URL, legacyData: URL, source: Source,
               removalRequested: @escaping (URL) -> Void, finished: @escaping (String?) -> Void) {
        let thread = Thread { [self] in
            let error = run(firmware: firmware, data: data, legacyData: legacyData, source: source,
                            removalRequested: removalRequested)
            DispatchQueue.main.async { finished(error) }
        }
        thread.name = "PortQuarry Rust guest"
        thread.qualityOfService = .userInteractive
        thread.start()
    }

    func touch(_ phase: String, x: Int, y: Int, at time: TimeInterval) {
        let code: UInt32
        switch phase {
        case "down": code = 1
        case "move": code = 2
        case "up": code = 6
        case "cancel": code = 8
        default: return
        }
        let touch = Touch(phase: code, x: Float(x), y: Float(y), time: time)
        lock.lock()
        if code == 2, touches.last?.phase == code {
            touches[touches.count - 1] = touch
        } else {
            touches.append(touch)
        }
        lock.unlock()
    }

    func stop() {
        lock.lock()
        stopping = true
        lock.signal()
        lock.unlock()
    }

    func returnHome() {
        lock.lock()
        returningHome = true
        pendingShortcut = nil
        lock.unlock()
    }

    func openShortcut(_ identifier: String, network: Bool, url: String?, failed: @escaping (String) -> Void) {
        lock.lock()
        pendingShortcut = Shortcut(identifier: identifier, network: network, url: url, failed: failed)
        lock.unlock()
    }

    func setActive(_ active: Bool) {
        lock.lock()
        self.active = active
        lock.signal()
        lock.unlock()
    }

    func setSound(_ sound: Bool) {
        lock.lock()
        self.sound = sound
        lock.unlock()
    }

    var cameraFrames: Int {
        lock.lock()
        defer { lock.unlock() }
        return liveCameraFrames
    }

    private func run(firmware: URL, data: URL, legacyData: URL, source: Source,
                     removalRequested: @escaping (URL) -> Void) -> String? {
        var error = [CChar](repeating: 0, count: 512)
        let files = FileManager.default
        if !files.fileExists(atPath: data.path), files.fileExists(atPath: legacyData.path) {
            guard pq_guest_migrate_data(firmware.path, data.path, legacyData.path, &error, error.count) else {
                return String(cString: error)
            }
        }
        let opened: Bool
        let continuous: Bool
        switch source {
        case .home(let applications, let documents, let network):
            guard let list = try? PropertyListSerialization.data(fromPropertyList: applications.map(\.path), format: .binary, options: 0) else {
                return "Could not prepare the list of imported apps."
            }
            opened = list.withUnsafeBytes { bytes in
                pq_guest_open_home(firmware.path, data.path, NSTemporaryDirectory(), documents.path,
                                   bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, network, &error, error.count)
            }
            continuous = false
        case .executable(let executable, let network):
            opened = pq_guest_open(firmware.path, executable, data.path, network, &error, error.count)
            continuous = false
        case .systemApp(let identifier, let network, let url):
            opened = pq_guest_open_system_app(firmware.path, data.path, identifier, network, url, &error, error.count)
            continuous = false
        case .application(let application, let network, let autoplay, let drawsContinuously):
            opened = pq_guest_open_application(firmware.path, application.path, NSTemporaryDirectory(), data.path, network, autoplay, &error, error.count)
            continuous = drawsContinuously
        }
        guard opened else { return String(cString: error) }
        let audio = AVAudioSession.sharedInstance()
        var activatedAudio = false
        defer {
            pq_guest_close()
            if activatedAudio {
                try? audio.setActive(false, options: .notifyOthersOnDeactivation)
            }
        }
        let context = Unmanaged.passUnretained(self).toOpaque()
        let draw: pq_frame_handler = { context, pixels, width, height, owner, jitActive in
            guard let context, let pixels, let owner else {
                pq_guest_release_frame(owner)
                return
            }
            Unmanaged<RustGuest>.fromOpaque(context).takeUnretainedValue().frame(pixels, Int(width), Int(height), owner, jitActive)
        }
        var firstFrame = true
        var firstFrameTimeRemaining = 45.0
        let frameInterval = 1.0 / 60.0
        var frameDeadline = TimeInterval.zero
        var playingSound: Bool?
        var cameraPixels: [UInt8] = []
        var nextCameraFrame = TimeInterval.zero
        var removalPath = [CChar](repeating: 0, count: Int(PATH_MAX))
        defer {
            if !cameraPixels.isEmpty { CameraFeed.shared.stop() }
        }
        while true {
            lock.lock()
            let stop = stopping
            let home = returningHome
            let active = self.active
            let playSound = sound && active
            let shortcut = active ? pendingShortcut : nil
            let input = active ? touches : []
            if active {
                returningHome = false
                pendingShortcut = nil
                touches.removeAll(keepingCapacity: true)
            }
            lock.unlock()
            if stop { return nil }
            if playingSound != playSound {
                if playSound {
                    do {
                        // The app's game-audio switch controls playback, including in Silent mode.
                        if !activatedAudio {
                            try audio.setCategory(.playback, options: .mixWithOthers)
                        }
                        try audio.setActive(true)
                        activatedAudio = true
                        let output = audio.currentRoute.outputs.map { $0.portType.rawValue }.joined(separator: ", ")
                        Self.audioLog.info("Game audio route: \(output, privacy: .public), volume \(audio.outputVolume)")
                    } catch {
                        Self.audioLog.error("Could not activate game audio: \(String(describing: error), privacy: .public)")
                    }
                }
                pq_guest_set_sound(playSound)
                playingSound = playSound
            }
            if active {
                if home { _ = pq_guest_return_home() }
                if let shortcut, !pq_guest_open_shortcut(shortcut.identifier, shortcut.network, shortcut.url, &error, error.count) {
                    let reason = String(cString: error)
                    DispatchQueue.main.async { shortcut.failed(reason) }
                }
            }
            if active && pq_guest_wants_camera() {
                if cameraPixels.isEmpty {
                    cameraPixels = [UInt8](repeating: 0, count: CameraFeed.width * CameraFeed.height * 4)
                    nextCameraFrame = 0
                }
                let now = ProcessInfo.processInfo.systemUptime
                if now >= nextCameraFrame {
                    nextCameraFrame = now + 0.1
                    cameraPixels.withUnsafeMutableBufferPointer { pixels in
                        guard let base = pixels.baseAddress,
                              CameraFeed.shared.copy(into: base, capacity: pixels.count) else { return }
                        if pq_guest_camera_frame(base, pixels.count) {
                            lock.lock()
                            liveCameraFrames += 1
                            lock.unlock()
                        }
                    }
                }
            } else if !cameraPixels.isEmpty {
                CameraFeed.shared.stop()
                _ = pq_guest_camera_frame(nil, 0)
                cameraPixels.removeAll()
            }
            if !active {
                frameDeadline = 0
                lock.lock()
                while !self.active && !stopping { lock.wait() }
                lock.unlock()
                continue
            }
            for touch in input {
                let age = max(0, ProcessInfo.processInfo.systemUptime - touch.time)
                _ = pq_guest_touch(touch.phase, touch.x, touch.y, UInt64(age * 1000))
            }
            let started = ProcessInfo.processInfo.systemUptime
            let result = autoreleasepool { pq_guest_render(20, draw, context, &error, error.count) }
            if result < 0 { return String(cString: error) }
            if pq_guest_take_application_removal(&removalPath, removalPath.count) {
                let url = URL(fileURLWithPath: String(cString: removalPath))
                DispatchQueue.main.async { removalRequested(url) }
            }
            if firstFrame {
                firstFrame = result == 0
                firstFrameTimeRemaining -= ProcessInfo.processInfo.systemUptime - started
                if firstFrame && firstFrameTimeRemaining <= 0 { return "Timed out waiting for the first iOS frame" }
            }
            if !continuous && result > 0 {
                // Pace over consecutive frames. A short render after a slow
                // frame can use unused time without adding another delay.
                let now = ProcessInfo.processInfo.systemUptime
                frameDeadline = max(frameDeadline + frameInterval, now - 3 * frameInterval)
                let remaining = frameDeadline - now
                if remaining > 0 {
                    Thread.sleep(forTimeInterval: remaining)
                }
            }
        }
    }
}
