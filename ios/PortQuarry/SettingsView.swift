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
    @AppStorage("safariAddress") private var safariAddress = "http://info.cern.ch/"
    @State private var showsAppPicker = false
    @State private var pickerError: String?

    static let discord = URL(string: "https://discord.gg/eGzEaP6TzR")!
    static let telegram = URL(string: "https://t.me/atomsprout")!
    static let project = URL(string: "https://github.com/atomsprout/portquarry")!

    /// Nothing can be started while there is no firmware or one is being installed.
    private var unavailable: Bool {
        if session.firmware == nil || installer.isWorking { return true }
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
                    Label("Home Screen", systemImage: "square.grid.3x3.fill")
                }
            } header: {
                Text("iOS 6")
            } footer: {
                Text("Starts again from the original lock screen.")
            }
            .disabled(unavailable)
            Section {
                Button("Settings") { openShortcut("com.apple.Preferences", title: "Settings", network: network) }
                Button("Safari") {
                    let address = safariAddress.trimmingCharacters(in: .whitespaces)
                    openShortcut("com.apple.mobilesafari", title: "Safari", network: true,
                                 url: address.isEmpty ? nil : address)
                }
                Button("Photos") {
                    openShortcut("com.apple.mobileslideshow", title: "Photos", network: network)
                }
            } header: {
                Text("Open an app")
            }
            .disabled(unavailable)
            Section {
                let applications = session.applications
                ForEach(applications, id: \.self) { application in
                    Button(application.deletingPathExtension().lastPathComponent) {
                        open { session.runApplication(application, network: network, sound: sound) }
                    }
                    .disabled(unavailable)
                    .swipeActions(allowsFullSwipe: false) {
                        if session.isRemovableApplication(application) {
                            Button("Remove", role: .destructive) {
                                do {
                                    try session.removeApplication(application, network: network, sound: sound)
                                    pickerError = nil
                                } catch {
                                    pickerError = error.localizedDescription
                                }
                            }
                        }
                    }
                }
                Button("Add App…") { showsAppPicker = true }
                if let pickerError {
                    Text(pickerError).font(.footnote).foregroundStyle(.red)
                }
            } header: {
                Text("Your apps")
            } footer: {
                Text("BuzzBee comes with PortQuarry. Add a decrypted .ipa built for iOS 6 or earlier; added apps also appear on the second Home page the next time the Home screen starts.")
            }
            Section("Options") {
                TextField("Safari address", text: $safariAddress)
                    .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                Toggle("Guest network access", isOn: $network)
                Toggle("Game sound", isOn: $sound)
            }
            if jit.showsStikDebug {
                Section {
                    Button(jit.actionTitle) { jit.enableWithStikDebug() }
                        .disabled(!jit.canRequest)
                    if let log = jit.diagnosticsLog {
                        ShareLink(item: log) { Label("Share JIT Log…", systemImage: "square.and.arrow.up") }
                    }
                } header: {
                    Text("JIT")
                } footer: {
                    Text(jit.status)
                }
            }
            Section("Firmware") {
                if let firmware = session.firmware {
                    Label("iOS 6.0 (10A403)", systemImage: "checkmark.circle.fill")
                    Text(firmware.path.hasPrefix(session.support.path) ? "Installed in this app" : firmware.lastPathComponent)
                        .font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                } else {
                    Label("Not installed", systemImage: "arrow.down.circle")
                }
                FirmwareControls()
            }
            Section {
                Button {
                    openURL(Report.issueURL(session: session))
                } label: {
                    Label("Report a Problem…", systemImage: "ladybug")
                }
            } header: {
                Text("Feedback")
            } footer: {
                Text("Opens a new GitHub issue in the browser with the lines below filled in. Nothing is sent until you submit it there; a GitHub account is needed.\n\n\(Report.details(session: session))")
            }
            Section {
                Link(destination: Self.discord) { Label("Discord", systemImage: "bubble.left.and.bubble.right") }
                Link(destination: Self.telegram) { Label("Telegram", systemImage: "paperplane") }
            } header: {
                Text("Community")
            } footer: {
                Text("Questions, quick feedback, and news about new versions.")
            }
            Section {
                LabeledContent("Version", value: Report.version)
                if let update = updates.update {
                    Link(destination: UpdateChecker.releases) {
                        LabeledContent("Version \(update.version) is out", value: "View")
                    }
                }
                Link(destination: Self.project) { Label("Source Code on GitHub", systemImage: "chevron.left.forwardslash.chevron.right") }
            } header: {
                Text("About")
            } footer: {
                if let update = updates.update {
                    Text("\(update.notes) Whenever you like, install the new .ipa the same way as before; your firmware and apps stay.")
                }
            }
        }
        .navigationTitle("Settings")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { updates.check() }
        // .ipa files have no reliable uniform type, so any file can be picked.
        .fileImporter(isPresented: $showsAppPicker, allowedContentTypes: [.item]) { result in
            pickerError = nil
            guard case .success(let url) = result else { return }
            guard ["ipa", "app"].contains(url.pathExtension.lowercased()) else {
                pickerError = "\(url.lastPathComponent) is not an .ipa file."
                return
            }
            do { try session.addApplication(url) } catch { pickerError = error.localizedDescription }
        }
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

    private static var thermal: String {
        switch ProcessInfo.processInfo.thermalState {
        case .nominal: return "nominal"
        case .fair: return "fair"
        case .serious: return "serious"
        case .critical: return "critical"
        @unknown default: return "unknown"
        }
    }

    static func details(session: GuestSession) -> String {
        let memory = Double(ProcessInfo.processInfo.physicalMemory) / 1_073_741_824
        var lines = [
            "PortQuarry \(version)",
            "\(UIDevice.current.systemName) \(UIDevice.current.systemVersion), \(model)",
            String(format: "Memory %.1f GB, thermal state %@", memory, thermal),
            "Firmware: \(session.firmware == nil ? "not installed" : "iOS 6.0 (10A403) installed")",
        ]
        if case .failed(let message) = session.phase {
            lines.append("Last session: \(message.prefix(300))")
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
