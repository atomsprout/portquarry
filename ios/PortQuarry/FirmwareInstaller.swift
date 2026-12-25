import Foundation

/// Downloads the iOS 6 firmware from Apple and finds the key for the installer.
final class FirmwareInstaller: NSObject, ObservableObject, URLSessionDownloadDelegate {
    static let shared = FirmwareInstaller()

    static let name = "iOS 6.0 (10A403)"
    static let source = URL(string: "https://secure-appldnld.apple.com/iOS6/Restore/041-7175.20120919.wvv7Y/iPhone3,1_6.0_10A403_Restore.ipsw")!
    static let keyService = URL(string: "https://api.ipsw.me/v4/keys/ipsw/iPhone3,1/10A403")!
    static let downloadSize: Int64 = 930_637_985
    /// The IPSW, its decrypted image and the unpacked system exist side by side for a moment.
    static let requiredSpace: Int64 = 3_200_000_000

    enum Stage: Equatable {
        case idle
        case downloading(Double)
        case lookingUpKey
        case needsKey(String)
        case failed(String)
    }

    @Published private(set) var stage: Stage = .idle
    @Published var manualKey = ""

    private lazy var session = URLSession(configuration: .default, delegate: self, delegateQueue: .main)
    private var task: URLSessionDownloadTask?
    private var pendingPackage: URL?
    private var removeWhenDone = false

    private var caches: URL { FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0] }
    private var package: URL { caches.appendingPathComponent("iPhone3,1_6.0_10A403_Restore.ipsw") }
    private var resumeFile: URL { caches.appendingPathComponent("ios6-download.resume") }

    var isWorking: Bool {
        switch stage {
        case .downloading, .lookingUpKey: return true
        default: return false
        }
    }

    /// Downloads the IPSW from Apple, continuing an earlier attempt when possible.
    func download() {
        if FileManager.default.fileExists(atPath: package.path) {
            install(package: package, removeWhenDone: true)
            return
        }
        let values = try? caches.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
        if let free = values?.volumeAvailableCapacityForImportantUsage, free < Self.requiredSpace {
            let needed = ByteCountFormatter.string(fromByteCount: Self.requiredSpace, countStyle: .file)
            stage = .failed(LF("Free up space first: setting up needs about %@.", needed))
            return
        }
        stage = .downloading(0)
        if let resume = try? Data(contentsOf: resumeFile) {
            task = session.downloadTask(withResumeData: resume)
        } else {
            task = session.downloadTask(with: Self.source)
        }
        task?.resume()
    }

    func cancel() {
        task?.cancel { data in
            if let data { try? data.write(to: self.resumeFile) }
        }
        task = nil
        stage = .idle
    }

    /// Installs from an IPSW that is already on the device.
    func install(package: URL, removeWhenDone: Bool) {
        pendingPackage = package
        self.removeWhenDone = removeWhenDone
        let supplied = ProcessInfo.processInfo.environment["PQ_FIRMWARE_KEY"] ?? manualKey
        if Self.isKey(supplied) {
            start(key: supplied)
            return
        }
        stage = .lookingUpKey
        var request = URLRequest(url: Self.keyService, timeoutInterval: 30)
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        URLSession.shared.dataTask(with: request) { data, _, error in
            DispatchQueue.main.async {
                if let data, let key = Self.rootKey(in: data) {
                    self.start(key: key)
                } else {
                    self.stage = .needsKey(error?.localizedDescription ?? L("The key service did not return a key."))
                }
            }
        }.resume()
    }

    func continueWithManualKey() {
        let key = manualKey.trimmingCharacters(in: .whitespacesAndNewlines)
        guard Self.isKey(key) else {
            stage = .needsKey(L("The key is 72 hexadecimal characters."))
            return
        }
        start(key: key)
    }

    /// Installs iOS 6.0 again over the current firmware: from an IPSW in Documents if there is one,
    /// otherwise downloaded from Apple. The current firmware stays in use until the new copy is unpacked.
    func reinstall() {
        if let package = GuestSession.shared.firmwarePackages.first {
            install(package: package, removeWhenDone: false)
        } else {
            download()
        }
    }

    private func start(key: String) {
        guard let package = pendingPackage else { return }
        stage = .idle
        let removeWhenDone = removeWhenDone
        let key = key.trimmingCharacters(in: .whitespacesAndNewlines)
        // A guest running from the firmware being replaced stops first.
        GuestSession.shared.switchTo {
            GuestSession.shared.installFirmware(package: package, key: key, removeWhenDone: removeWhenDone)
        }
    }

    static func isKey(_ text: String) -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.count == 72 && trimmed.allSatisfy(\.isHexDigit)
    }

    static func rootKey(in data: Data) -> String? {
        guard let listing = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let keys = listing["keys"] as? [[String: Any]] else { return nil }
        let key = keys.first { $0["image"] as? String == "RootFileSystem" }?["key"] as? String
        return key.flatMap { isKey($0) ? $0 : nil }
    }

    // MARK: URLSessionDownloadDelegate

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didWriteData bytesWritten: Int64,
                    totalBytesWritten: Int64, totalBytesExpectedToWrite: Int64) {
        guard task === downloadTask else { return }
        let total = totalBytesExpectedToWrite > 0 ? totalBytesExpectedToWrite : Self.downloadSize
        stage = .downloading(Double(totalBytesWritten) / Double(total))
    }

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didFinishDownloadingTo location: URL) {
        guard task === downloadTask else { return }
        try? FileManager.default.removeItem(at: package)
        do {
            try FileManager.default.moveItem(at: location, to: package)
            try? FileManager.default.removeItem(at: resumeFile)
        } catch {
            stage = .failed(error.localizedDescription)
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        guard self.task === task else { return }
        self.task = nil
        if let error = error as NSError? {
            if error.code == NSURLErrorCancelled {
                stage = .idle
                return
            }
            if let resume = error.userInfo[NSURLSessionDownloadTaskResumeData] as? Data {
                try? resume.write(to: resumeFile)
            }
            stage = .failed(error.localizedDescription)
        } else if FileManager.default.fileExists(atPath: package.path) {
            install(package: package, removeWhenDone: true)
        } else if case .downloading = stage {
            stage = .failed(L("The downloaded firmware file is unavailable. Try downloading again."))
        }
    }
}
