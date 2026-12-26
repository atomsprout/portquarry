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

    private struct Shortcut {
        let identifier: String
        let network: Bool
        let url: String?
        let failed: (String) -> Void
    }

    /// An imported app added to or removed from the running Home screen.
    enum ApplicationChange {
        case install(URL, documents: URL)
        case uninstall(URL)
    }

    private struct PendingChange {
        let change: ApplicationChange
        let failed: (String) -> Void
    }

    private let lock = NSCondition()
    private var dataReads: [() -> Void] = []
    private var acceptsDataReads = true
    private var pendingChanges: [PendingChange] = []
    private var stopping = false
    private var returningHome = false
    private var releasingMemory = false
    private var pendingShortcut: Shortcut?
    private var pauseCompletion: (@MainActor () -> Void)?
    private var active = true
    private var sound: Bool
    /// A Guest network access setting not yet given to the guest.
    private var pendingNetwork: Bool?
    private var liveCameraFrames = 0
    private let frame: (UnsafeRawPointer, Int, Int, UnsafeMutableRawPointer, Bool) -> Void
    /// Called on the main thread when iOS 6 tried to use the network while Guest network access was off.
    var networkBlocked: (@MainActor () -> Void)?

    init(sound: Bool, frame: @escaping (UnsafeRawPointer, Int, Int, UnsafeMutableRawPointer, Bool) -> Void) {
        self.sound = sound
        self.frame = frame
    }

    func start(firmware: URL, data: URL, legacyData: URL, source: Source,
               removalRequested: @escaping (URL) -> Void, finished: @escaping @MainActor (String?) -> Void) {
        let thread = Thread { [self] in
            let error = run(firmware: firmware, data: data, legacyData: legacyData, source: source,
                            removalRequested: removalRequested)
            lock.lock()
            acceptsDataReads = false
            let reads = dataReads
            dataReads.removeAll()
            lock.unlock()
            // The guest has closed, so any remaining reads can still finish here.
            for read in reads { read() }
            DispatchQueue.main.async { finished(error) }
        }
        thread.name = "PortQuarry Rust guest"
        thread.qualityOfService = .userInteractive
        thread.start()
    }

    /// Reaches the guest at once, also while it is drawing a frame or waiting.
    /// `finger` tells apart the fingers that are down at once.
    func touch(_ phase: String, finger: UInt32, x: CGFloat, y: CGFloat, at time: TimeInterval) {
        let code: UInt32
        switch phase {
        case "down": code = 1
        case "move": code = 2
        case "up": code = 6
        case "cancel": code = 8
        default: return
        }
        let age = max(0, ProcessInfo.processInfo.systemUptime - time)
        pq_guest_touch(finger, code, Float(x), Float(y), UInt64(age * 1000))
    }

    func stop() {
        lock.lock()
        stopping = true
        lock.signal()
        lock.unlock()
    }

    func releaseMemory() {
        lock.lock()
        releasingMemory = true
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

    /// Adds or removes an app on the running Home screen; `failed` runs on the main queue.
    func changeApplication(_ change: ApplicationChange, failed: @escaping (String) -> Void) {
        lock.lock()
        pendingChanges.append(PendingChange(change: change, failed: failed))
        lock.unlock()
    }

    func readAppData(_ read: @escaping () -> Void) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard acceptsDataReads else { return false }
        dataReads.append(read)
        lock.signal()
        return true
    }

    func setActive(_ active: Bool, onPause: (@MainActor () -> Void)? = nil) {
        lock.lock()
        self.active = active
        if let onPause { pauseCompletion = onPause }
        lock.signal()
        lock.unlock()
    }

    var playsSound: Bool {
        lock.lock()
        defer { lock.unlock() }
        return sound
    }

    func setSound(_ sound: Bool) {
        lock.lock()
        self.sound = sound
        lock.unlock()
    }

    /// Turns Guest network access on or off while the guest runs.
    func setNetwork(_ enabled: Bool) {
        lock.lock()
        pendingNetwork = enabled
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
        let bitmapAcceleration = ProcessInfo.processInfo.environment["PQ_BITMAP_ACCEL"]
            .map { $0 != "0" }
            ?? (UserDefaults.standard.object(forKey: "bitmapAcceleration") as? Bool ?? true)
        pq_guest_set_bitmap_acceleration(bitmapAcceleration)
        pq_guest_set_uikit_window_server(UserDefaults.standard.object(forKey: "uikitWindowServer") as? Bool ?? true)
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
                return L("Could not prepare the list of imported apps.")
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
        var wasActive = true
        var blockedNetworkAttempts = pq_guest_blocked_network_attempts()
        var removalPath = [CChar](repeating: 0, count: Int(PATH_MAX))
        defer {
            if !cameraPixels.isEmpty { CameraFeed.shared.stop() }
        }
        while true {
            lock.lock()
            let stop = stopping
            let home = returningHome
            let releaseMemory = releasingMemory
            releasingMemory = false
            let active = self.active
            let pauseCompletion = self.pauseCompletion
            self.pauseCompletion = nil
            let save = stop || (!active && wasActive) || pauseCompletion != nil
            let resume = active && (!wasActive || save) && !stop
            wasActive = active
            let playSound = sound && active
            let network = pendingNetwork
            pendingNetwork = nil
            let shortcut = active ? pendingShortcut : nil
            let changes = active ? pendingChanges : []
            if active {
                pendingChanges.removeAll()
                returningHome = false
                pendingShortcut = nil
            }
            let reads = stop ? [] : dataReads
            if !stop { dataReads.removeAll() }
            lock.unlock()
            if save { pq_guest_set_foreground(false) }
            if let pauseCompletion { DispatchQueue.main.async { pauseCompletion() } }
            if stop { return nil }
            for read in reads { read() }
            if releaseMemory { pq_guest_release_suspended() }
            if let network { pq_guest_set_network(network) }
            let blocked = pq_guest_blocked_network_attempts()
            if blocked != blockedNetworkAttempts {
                blockedNetworkAttempts = blocked
                if let networkBlocked { DispatchQueue.main.async { networkBlocked() } }
            }
            if resume { pq_guest_set_foreground(true) }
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
            for pending in changes {
                let applied: Bool
                switch pending.change {
                case .install(let application, let documents):
                    applied = pq_guest_install_application(application.path, NSTemporaryDirectory(), documents.path,
                                                           &error, error.count)
                case .uninstall(let application):
                    error[0] = 0
                    applied = pq_guest_uninstall_application(application.path)
                }
                if !applied {
                    let reason = String(cString: error)
                    DispatchQueue.main.async { pending.failed(reason) }
                }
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
                while !self.active && !stopping && !releasingMemory && self.pauseCompletion == nil && dataReads.isEmpty { lock.wait() }
                lock.unlock()
                continue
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
                if firstFrame && firstFrameTimeRemaining <= 0 { return L("Timed out waiting for the first iOS frame") }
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
