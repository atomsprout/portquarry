import SwiftUI
import UIKit

/// Everything that is not the guest's own screen: other ways to start, imported apps, options,
/// the firmware, where to report a problem, and whether a newer version exists.
struct SettingsView: View {
    @EnvironmentObject private var session: GuestSession
    @Environment(\.openURL) private var openURL
    @Environment(\.dismiss) private var dismiss
    @ObservedObject private var updates = UpdateChecker.shared
    @ObservedObject private var installer = FirmwareInstaller.shared
    @ObservedObject private var jit = IOSJIT.shared
    @AppStorage("guestNetwork") private var network = false
    @AppStorage("sound") private var sound = true
    @AppStorage("bitmapAcceleration") private var bitmapAcceleration = true
    @AppStorage("uikitWindowServer") private var uikitWindowServer = true
    @AppStorage("safariAddress") private var safariAddress = "http://info.cern.ch/"
    @AppStorage(AppearanceMode.storageKey) private var appearance = AppearanceMode.system.rawValue
    @AppStorage(DiagnosticLog.enabledKey) private var diagnosticLog = false
    @State private var logMessage: String?
    @State private var transferMessage: String?
    @State private var confirmingImport = false
    @State private var pendingImport: URL?

    static let discord = URL(string: "https://discord.gg/eGzEaP6TzR")!
    static let telegram = URL(string: "https://t.me/atomsprout")!
    static let project = URL(string: "https://github.com/atomsprout/portquarry")!

    /// Nothing can be started while there is no firmware or one is being installed.
    private var unavailable: Bool {
        if session.firmware == nil || installer.isWorking || session.isChangingAppData { return true }
        switch session.phase {
        case .idle, .failed, .running: return false
        default: return true
        }
    }

    /// Closes Settings and starts a guest, stopping the one on screen first.
    private func open(_ start: @escaping () -> Void) {
        dismiss()
        session.switchTo(start)
    }

    private func openShortcut(_ identifier: String, title: String, network: Bool, url: String? = nil) {
        dismiss()
        session.openSystemShortcut(identifier, title: title, network: network, url: url)
    }

    var body: some View {
        List {
            Section {
                Button {
                    open { session.runHome(network: network, sound: sound) }
                } label: {
                    Label(L("Home Screen"), systemImage: "square.grid.3x3.fill")
                }
            } header: {
                Text(L("iOS 6"))
            } footer: {
                Text(L("Starts again from the original lock screen."))
            }
            .disabled(unavailable)
            Section {
                Picker(L("Appearance"), selection: $appearance) {
                    Text(L("Follow System")).tag(AppearanceMode.system.rawValue)
                    Text(L("White Mode")).tag(AppearanceMode.light.rawValue)
                    Text(L("Black Mode")).tag(AppearanceMode.dark.rawValue)
                }
            } header: {
                Text(L("Appearance"))
            } footer: {
                Text(L("White mode shows the iOS 6 startup screen white with a black Apple logo and gives the Home button a white finish. Black mode shows a black startup screen with a white Apple logo. Follow System uses this device’s appearance."))
            }
            Section {
                Button(L("Settings")) { openShortcut("com.apple.Preferences", title: L("Settings"), network: network) }
                Button(L("Safari")) {
                    let address = safariAddress.trimmingCharacters(in: .whitespaces)
                    openShortcut("com.apple.mobilesafari", title: L("Safari"), network: true,
                                 url: address.isEmpty ? nil : address)
                }
                Button(L("Photos")) {
                    openShortcut("com.apple.mobileslideshow", title: L("Photos"), network: network)
                }
            } header: {
                Text(L("Open an app"))
            }
            .disabled(unavailable)
            Section {
                NavigationLink {
                    AppsView(canOpen: !unavailable) { application in
                        open { session.runApplication(application, network: network, sound: sound) }
                    }
                } label: {
                    HStack {
                        Label(L("Your apps"), systemImage: "square.grid.2x2.fill")
                        Spacer()
                        Text("\(session.applications.count)")
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                    }
                }
            } footer: {
                if let name = session.addingApplication {
                    Text(LF("Adding %@…", name)).foregroundStyle(.secondary)
                } else if let error = session.applicationError {
                    Text(error).foregroundStyle(.red)
                }
            }
            if session.firmware != nil {
                Section {
                    NavigationLink {
                        GuestFilesView(identifier: "/firmware", backups: false)
                    } label: {
                        Text(L("Firmware (Read Only)"))
                    }
                    NavigationLink {
                        GuestFilesView(identifier: "/data", backups: false)
                    } label: {
                        Text(L("Guest Data"))
                    }
                } header: {
                    Text(L("Guest Files"))
                }
                Section {
                    Button {
                        transferMessage = nil
                        session.exportEverything(network: network, sound: sound) { result in
                            switch result {
                            case .success(let url):
                                transferMessage = L("The backup is ready to save or share.")
                                Share.present(url)
                            case .failure(let error):
                                transferMessage = LF("Export failed: %@", error.localizedDescription)
                            }
                        }
                    } label: {
                        Label(L("Export All Records…"), systemImage: "square.and.arrow.up")
                    }
                    Button {
                        transferMessage = nil
                        FilePicker.present(asCopy: true) { url in
                            // Let the picker finish closing before showing our confirmation.
                            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) {
                                pendingImport = url
                                confirmingImport = true
                            }
                        }
                    } label: {
                        Label(L("Import All Records…"), systemImage: "square.and.arrow.down")
                    }
                    if let status = session.backupStatus {
                        HStack(spacing: 8) {
                            ProgressView()
                            Text(status).foregroundStyle(.secondary)
                        }
                    }
                    if let transferMessage {
                        Text(transferMessage).font(.footnote).foregroundStyle(.secondary)
                    }
                } header: {
                    Text(L("Move to Another Device"))
                } footer: {
                    Text(L("One file with every iOS 6 record — notes, contacts, photos, messages, Safari and app data — plus your imported apps. The firmware is not included. Exporting starts Home again when it finishes. Importing replaces all current records and imported apps on this device; export the current records first if you may need them. A backup can contain personal data, so store it somewhere safe."))
                }
                .confirmationDialog(L("Import All Records?"), isPresented: $confirmingImport,
                                    titleVisibility: .visible) {
                    Button(L("Replace All Records"), role: .destructive) {
                        guard let url = pendingImport else { return }
                        pendingImport = nil
                        transferMessage = nil
                        session.importEverything(from: url, network: network, sound: sound) { result in
                            try? FileManager.default.removeItem(at: url)
                            switch result {
                            case .success(let summary):
                                transferMessage = LF("Backup imported: %@", summary)
                            case .failure(let error):
                                transferMessage = LF("Import failed: %@", error.localizedDescription)
                            }
                        }
                    }
                    Button(L("Cancel"), role: .cancel) {
                        if let url = pendingImport {
                            try? FileManager.default.removeItem(at: url)
                            pendingImport = nil
                        }
                    }
                } message: {
                    Text(LF("This replaces every iOS 6 record and all imported apps on this device with “%@”. The firmware is not changed.", pendingImport?.lastPathComponent ?? L("the chosen backup")))
                }
                .disabled(unavailable)
            }
            Section {
                TextField(L("Safari address"), text: $safariAddress)
                    .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                Toggle(isOn: $network) { Text(L("Guest network access")) }
                Toggle(isOn: $sound) { Text(L("Game sound")) }
            } header: {
                Text(L("Options"))
            }
            Section {
                Toggle(isOn: $bitmapAcceleration) { Text(L("Accelerated bitmap drawing")) }
                    .onChange(of: bitmapAcceleration) { enabled in
                        pq_guest_set_bitmap_acceleration(enabled)
                    }
                Toggle(isOn: $uikitWindowServer) { Text(L("Window server rendering (experimental)")) }
                    .onChange(of: uikitWindowServer) { enabled in
                        pq_guest_set_uikit_window_server(enabled)
                    }
            } header: {
                Text(L("Rendering"))
            } footer: {
                Text(L("On: system apps use the original iOS window server. Off: system apps use bitmap rendering. The app does not switch automatically; turn this off if a page looks wrong."))
            }
            if jit.showsJITPanel {
                Section {
                    Button(jit.actionTitle) { jit.requestJIT() }
                        .disabled(!jit.canRequest)
                    if let log = jit.diagnosticsLog {
                        CompatibleShareLink(item: log) { Label(L("Share JIT Log…"), systemImage: "square.and.arrow.up") }
                    }
                } header: {
                    Text("JIT")
                } footer: {
                    Text(jit.status)
                }
            }
            Section {
                if let firmware = session.firmware {
                    Label(L("iOS 6.0 (10A403)"), systemImage: "checkmark.circle.fill")
                    Text(firmware.path.hasPrefix(session.support.path) ? L("Installed in this app") : firmware.lastPathComponent)
                        .font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                    if !GuestSession.hasAllKeyboards(firmware) {
                        Label(L("Installed by an older PortQuarry without the keyboards for other languages. They type English instead, and installs from before 0.5.33 can't type at all with iOS 6 set to Chinese. Tap Reinstall iOS 6.0 below to add them; your data and apps stay."),
                              systemImage: "exclamationmark.triangle")
                            .font(.footnote).foregroundStyle(.orange)
                    }
                } else {
                    Label(L("Not installed"), systemImage: "arrow.down.circle")
                }
                FirmwareControls()
            } header: {
                Text(L("Firmware"))
            }
            Section {
                Button {
                    openURL(Report.issueURL(session: session))
                } label: {
                    Label(L("Report a Problem…"), systemImage: "ladybug")
                }
            } header: {
                Text(L("Feedback"))
            } footer: {
                Text(LF("Opens a new GitHub issue in the browser with the lines below filled in. Nothing is sent until you submit it there; a GitHub account is needed.\n\n%@", Report.details(session: session)))
            }
            Section {
                Toggle(isOn: $diagnosticLog) { Text(L("Record diagnostic log")) }
                    .onChange(of: diagnosticLog) { enabled in
                        if enabled { DiagnosticLog.startIfEnabled(session: session) } else { DiagnosticLog.stop() }
                    }
                Button {
                    if let log = DiagnosticLog.export(jitLog: jit.diagnosticsLog) {
                        logMessage = nil
                        Share.present(log)
                    } else {
                        logMessage = L("There is nothing to export yet. Turn on Record diagnostic log, then use the app until the problem happens.")
                    }
                } label: {
                    Label(L("Export Log…"), systemImage: "square.and.arrow.up")
                }
                if let logMessage {
                    Text(logMessage).font(.footnote).foregroundStyle(.secondary)
                }
            } header: {
                Text(L("Diagnostic log"))
            } footer: {
                Text(L("While on, each launch writes a log on this device: PortQuarry's own messages, what iOS 6 apps print, crashes, and every ten seconds the memory use. It stays on until you turn it off and keeps the last 10 launches. If PortQuarry closes by itself, open it again and export: the previous launch is included. A short crash report is always kept, even while the log is off, and Export Log includes it. Nothing is sent unless you share the file."))
            }
            Section {
                Link(destination: Self.discord) { Label(L("Discord"), systemImage: "bubble.left.and.bubble.right") }
                Link(destination: Self.telegram) { Label(L("Telegram"), systemImage: "paperplane") }
            } header: {
                Text(L("Community"))
            } footer: {
                Text(L("Questions, quick feedback, and news about new versions."))
            }
            Section {
                CompatibleLabeledContent(L("Version"), value: Report.version)
                if let update = updates.update {
                    Link(destination: UpdateChecker.releases) {
                CompatibleLabeledContent(LF("Version %@ is out", update.version), value: L("View"))
                    }
                }
                Link(destination: Self.project) { Label(L("Source Code on GitHub"), systemImage: "chevron.left.forwardslash.chevron.right") }
            } header: {
                Text(L("About"))
            } footer: {
                if let update = updates.update {
                    Text(LF("%@ Whenever you like, install the new .ipa the same way as before; your firmware and apps stay.", update.notes))
                }
            }
        }
        .disabled(session.isChangingAppData)
        .navigationTitle(L("Settings"))
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { updates.check() }
    }
}

/// What a report says about this device and this copy of the app.
enum Report {
    static var version: String {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String ?? "?"
        let build = info?["CFBundleVersion"] as? String ?? "?"
        return "\(short) (\(build))"
    }

    /// The hardware identifier, such as iPhone14,7.
    static var model: String {
        var system = utsname()
        uname(&system)
        return withUnsafeBytes(of: &system.machine) { bytes in
            String(decoding: bytes.prefix(while: { $0 != 0 }), as: UTF8.self)
        }
    }

    /// How this copy runs: on its own, or loaded by LiveContainer, which sets LC_HOME_PATH in its process.
    static var installation: String {
        ProcessInfo.processInfo.environment["LC_HOME_PATH"] != nil ? L("inside LiveContainer") : L("standalone")
    }

    private static var thermal: String {
        switch ProcessInfo.processInfo.thermalState {
        case .nominal: return L("nominal")
        case .fair: return L("fair")
        case .serious: return L("serious")
        case .critical: return L("critical")
        @unknown default: return L("unknown")
        }
    }

    static func details(session: GuestSession) -> String {
        let memory = Double(ProcessInfo.processInfo.physicalMemory) / 1_073_741_824
        var lines = [
            LF("PortQuarry %@, %@", version, installation),
            "\(UIDevice.current.systemName) \(UIDevice.current.systemVersion), \(model)",
            LF("Memory %.1f GB, thermal state %@", memory, thermal),
            LF("Firmware: %@", session.firmware == nil ? L("not installed") : L("iOS 6.0 (10A403) installed")),
        ]
        if case .failed(let message) = session.phase {
            lines.append(LF("Last session: %@", String(message.prefix(300))))
        }
        return lines.joined(separator: "\n")
    }

    static func issueURL(session: GuestSession) -> URL {
        let body = """
        **What happened**


        **What you did before it happened**


        **System**
        \(details(session: session))
        """
        var components = URLComponents(string: "https://github.com/atomsprout/portquarry/issues/new")!
        components.queryItems = [URLQueryItem(name: "body", value: body)]
        return components.url!
    }
}
