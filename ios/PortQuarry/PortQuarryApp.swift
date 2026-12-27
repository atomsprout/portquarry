import SwiftUI
import UIKit
import UniformTypeIdentifiers

@main
struct PortQuarryApp: App {
    @StateObject private var session = GuestSession.shared
    @ObservedObject private var installer = FirmwareInstaller.shared
    @Environment(\.scenePhase) private var scenePhase
    /// Whether the iOS 6 app in front turned off its idle timer, as games do; polled each second.
    @State private var guestWantsScreenOn = false
    private let guestScreenPoll = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

    private var keepsScreenOn: Bool {
        guard scenePhase == .active else { return false }
        if case .downloading = installer.stage { return true }
        if case .importing = session.phase { return true }
        if session.isChangingAppData { return true }
        if guestWantsScreenOn { return true }
        return ProcessInfo.processInfo.environment["PQ_CAPTURE"] != nil
    }

    var body: some Scene {
        WindowGroup {
            ContentView()
                .environmentObject(session)
                .onAppear {
                    session.start()
                    UIApplication.shared.isIdleTimerDisabled = keepsScreenOn
                    updateScenePhase(scenePhase)
                    // A system alert over the app keeps the scene inactive; a scripted run
                    // (PQ_STIKDEBUG) still has to send its request.
                    IOSJIT.shared.startAutomatedRequest()
                }
                .onReceive(guestScreenPoll) { _ in
                    // False once iOS 6 stops or the Home screen is in front.
                    guestWantsScreenOn = pq_guest_wants_screen_on()
                }
        }
        .onChange(of: keepsScreenOn) { keepsScreenOn in
            UIApplication.shared.isIdleTimerDisabled = keepsScreenOn
        }
        .onChange(of: scenePhase) { phase in
            updateScenePhase(phase)
        }
    }

    private func updateScenePhase(_ phase: ScenePhase) {
        // Flush pending guest preferences before pausing in the background.
        switch phase {
        case .background: session.putAway()
        case .active:
            session.start()
            session.takeUp()
            IOSJIT.shared.startAutomatedRequest()
        default: break
        }
    }
}

/// The app opens on the guest's Home screen. Everything else is behind the gear button: other
/// ways to start, imported apps, options, the firmware, and where to send feedback.
struct ContentView: View {
    @EnvironmentObject private var session: GuestSession
    @ObservedObject private var installer = FirmwareInstaller.shared
    @AppStorage("guestNetwork") private var network = false
    @AppStorage("sound") private var sound = true
    @AppStorage(AppearanceMode.storageKey) private var appearance = AppearanceMode.system.rawValue
    @State private var autorunDone = false
    @State private var homeStarted = false
    @State private var showsSettings = false
    @State private var offersCrashReport = false

    var body: some View {
        Group {
            switch session.phase {
            case .starting:
                BootScreen().ignoresSafeArea()
            case .running(let title):
                ScreenView(title: title, showsSettings: $showsSettings)
            default:
                if session.firmware == nil {
                    SetupView(showsSettings: $showsSettings)
                } else {
                    StartView(showsSettings: $showsSettings)
                }
            }
        }
        .alert(session.removalError == nil ? L("Couldn’t open app") : L("Couldn’t remove app"), isPresented: Binding(
            get: { session.shortcutError != nil || session.removalError != nil },
            set: {
                if !$0 {
                    session.shortcutError = nil
                    session.removalError = nil
                }
            }
        )) {
            Button(L("OK"), role: .cancel) {}
        } message: {
            Text(session.removalError ?? session.shortcutError ?? "")
        }
        .alert(L("Remove app?"), isPresented: Binding(
            get: { session.requestedRemoval != nil },
            set: { if !$0 { session.cancelApplicationRemoval() } }
        ), presenting: session.requestedRemoval) { application in
            Button(L("Remove"), role: .destructive) {
                session.confirmApplicationRemoval(application, network: network, sound: sound)
            }
            Button(L("Cancel"), role: .cancel) { session.cancelApplicationRemoval() }
        } message: { application in
            Text(LF("Remove %@ from the iOS 6 Home Screen?", application.deletingPathExtension().lastPathComponent))
        }
        .alert(L("PortQuarry closed unexpectedly last time"), isPresented: $offersCrashReport) {
            Button(L("Share Report…")) {
                CrashRecord.answered()
                if let log = DiagnosticLog.export(jitLog: IOSJIT.shared.diagnosticsLog) { Share.present(log) }
            }
            Button(L("Not Now"), role: .cancel) { CrashRecord.answered() }
        } message: {
            Text(L("A crash report was saved on this device. To help us find the cause, share the file and send it to us on Discord or Telegram, or attach it to a GitHub issue, with a few words about what you were doing. The gear menu has the links. Nothing is sent unless you share it. You can also share it later with Export Log in the gear menu."))
        }
        .sheet(isPresented: $showsSettings) {
            CompatibleNavigationStack {
                SettingsView()
                    .toolbar {
                        ToolbarItem(placement: .confirmationAction) { Button(L("Done")) { showsSettings = false } }
                    }
            }
            .environmentObject(session)
            .preferredColorScheme(selectedColorScheme)
        }
        .onAppear {
            UpdateChecker.shared.check()
            session.start()
            offersCrashReport = CrashRecord.offersReport
        }
        .onOpenURL { url in
            // An .ipa opened in PortQuarry from Files or Safari; Settings shows it being added.
            guard url.isFileURL, ["ipa", "app"].contains(url.pathExtension.lowercased()) else { return }
            session.openApplicationFile(url)
            showsSettings = true
        }
        .onChange(of: sound) { enabled in session.setSound(enabled) }
        .onChange(of: network) { enabled in session.setNetwork(enabled) }
        .overlay(alignment: .top) { NetworkHint() }
        .task { startIdleSession() }
        .onChange(of: session.phase) { _ in startIdleSession() }
        .onChange(of: session.firmware) { firmware in
            // Firmware installed again over an older copy: back to the Home screen, as after the first install.
            guard firmware != nil else { return }
            homeStarted = false
            startIdleSession()
        }
        .preferredColorScheme(selectedColorScheme)
    }

    /// nil in Follow System, otherwise the white or black mode chosen in Settings.
    private var selectedColorScheme: ColorScheme? {
        AppearanceMode(rawValue: appearance)?.colorScheme
    }

    @MainActor private func startIdleSession() {
        guard session.phase == .idle, !session.isChangingAppData else { return }
        let environment = ProcessInfo.processInfo.environment
        if !autorunDone {
            // Lets automated runs open a guest without touching the screen.
            if session.firmware == nil {
                // A bundled firmware unpacks itself; anything else waits for a button unless automation asks.
                let automatic = environment["PQ_AUTOIMPORT"] != nil ? session.firmwareArchives.first : nil
                if let archive = session.bundledFirmware ?? automatic {
                    session.importFirmware(archive)
                    return
                }
                if environment["PQ_AUTOINSTALL"] != nil, !installer.isWorking {
                    if let package = session.firmwarePackages.first {
                        installer.install(package: package, removeWhenDone: false)
                    } else {
                        installer.download()
                    }
                    return
                }
            } else if environment["PQ_AUTOINSTALL"] == "replace", let firmware = session.firmware,
                      !GuestSession.hasAllKeyboards(firmware), !installer.isWorking,
                      let package = session.firmwarePackages.first {
                // Lets device checks bring firmware from before 0.5.34 up to date, as Install does.
                installer.install(package: package, removeWhenDone: false)
                return
            }
            autorunDone = true
            if let script = environment["PQ_SCRIPT"] { session.runScript(script, network: network, sound: sound) }
            switch environment["PQ_AUTORUN"] {
            case "home": session.runHome(network: network, sound: sound)
            case "settings": session.runSettings(network: network)
            case "safari": session.runSystemApp("com.apple.mobilesafari", title: "Safari", network: true, url: environment["PQ_URL"])
            case "photos": session.runSystemApp("com.apple.mobileslideshow", title: "Photos", network: network)
            case "app": if let application = session.applications.first { session.runApplication(application, network: network, sound: sound) }
            case "buzzbee": if let game = session.includedGames.first { session.runApplication(game, network: network, sound: sound) }
            case let other?:
                // system:<bundle identifier> opens any app of the firmware, for automated checks.
                if other.hasPrefix("system:") {
                    let identifier = String(other.dropFirst("system:".count))
                    session.runSystemApp(identifier, title: identifier, network: network)
                }
            default: break
            }
        }
        // Once per launch, and again right after the firmware has been installed: straight to the
        // Home screen. A guest that stops later leaves the start page, so it cannot loop.
        let automated = environment["PQ_AUTORUN"] != nil || environment["PQ_SCRIPT"] != nil
        if !homeStarted, !automated, session.firmware != nil, !session.hasPendingStart {
            homeStarted = true
            session.runHome(network: network, sound: sound)
        }
    }
}

/// The gear in the top right corner of every page.
struct SettingsButton: View {
    @Binding var showsSettings: Bool

    var body: some View {
        Button {
            showsSettings = true
        } label: {
            Image(systemName: "gearshape").font(.title3).frame(width: 44, height: 44)
        }
        .accessibilityLabel(Text(L("Settings")))
    }
}

/// First launch: a welcome page that says what happens next. There is no iOS 6 yet.
struct SetupView: View {
    @EnvironmentObject private var session: GuestSession
    @Binding var showsSettings: Bool

    var body: some View {
        CompatibleNavigationStack {
            ScrollView {
                VStack(spacing: 22) {
                    VStack(spacing: 8) {
                        Image("Logo").resizable().frame(width: 84, height: 84)
                            .clipShape(RoundedRectangle(
                                cornerRadius: 84 * AppIconMask.cornerRadiusRatio,
                                style: .continuous
                            ))
                            .shadow(color: .black.opacity(0.15), radius: 8, y: 4)
                            .accessibilityHidden(true)
                        Text(L("Welcome to PortQuarry")).font(.title2.bold())
                        Text(L("The original iOS 6 of the iPhone 4, running on this device."))
                            .font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
                    }
                    .padding(.top, 4)

                    VStack(alignment: .leading, spacing: 14) {
                        if session.bundledFirmware != nil {
                            SetupStep(number: 1, title: L("Preparing iOS 6.0"),
                                      detail: L("The system that came with this copy is unpacked once. It takes about a minute."))
                        } else {
                            SetupStep(number: 1, title: L("Download iOS 6 from Apple"),
                                      detail: L("930 MB from Apple's own servers, unpacked on this device; about 1.2 GB stays. Use Wi-Fi, and allow wireless data if iOS asks. It takes a few minutes."))
                        }
                        SetupStep(number: 2, title: L("Slide to unlock"),
                                  detail: L("The Home screen opens by itself. Tap icons to open apps; the round button below the screen is the Home button."))
                        SetupStep(number: 3, title: L("Play BuzzBee"),
                                  detail: L("Swipe left to the second Home page and tap the bee. Tap anywhere to fly through the gaps."))
                    }
                    .padding(18)
                    .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 16, style: .continuous))

                    VStack(spacing: 12) {
                        FirmwareControls(prominent: true)
                    }
                    .frame(maxWidth: .infinity)
                }
                .padding(.horizontal, 20)
                .padding(.bottom, 32)
                .frame(maxWidth: 520)
                .frame(maxWidth: .infinity)
            }
            .background(Color(.systemGroupedBackground).ignoresSafeArea())
            .toolbar { ToolbarItem(placement: .topBarTrailing) { SettingsButton(showsSettings: $showsSettings) } }
        }
    }
}

/// One numbered step on the welcome page.
struct SetupStep: View {
    let number: Int
    let title: String
    let detail: String

    var body: some View {
        HStack(alignment: .top, spacing: 14) {
            Text("\(number)").font(.subheadline.bold()).foregroundStyle(.white)
                .frame(width: 28, height: 28).background(Circle().fill(Color.accentColor))
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(.headline)
                Text(detail).font(.footnote).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// Shown while the runtime starts and after a guest has stopped.
struct StartView: View {
    @EnvironmentObject private var session: GuestSession
    @Binding var showsSettings: Bool
    @AppStorage("guestNetwork") private var network = false
    @AppStorage("sound") private var sound = true

    var body: some View {
        CompatibleNavigationStack {
            VStack(spacing: 20) {
                Spacer()
                switch session.phase {
                case .starting:
                    BootScreen()
                case .importing(let progress):
                    ProgressView(value: progress) { Text(L("Importing firmware")) }.padding(.horizontal, 40)
                case .installing(let label, let progress):
                    ProgressView(value: progress) { Text(label) }.padding(.horizontal, 40)
                default:
                    Button {
                        session.runHome(network: network, sound: sound)
                    } label: {
                        Label(L("Home Screen"), systemImage: "square.grid.3x3.fill").font(.headline).padding(.horizontal, 12)
                    }
                    .buttonStyle(.borderedProminent).controlSize(.large)
                    Text(L("Starts the original lock screen. Slide to unlock, open apps from their icons, and press the Home button below the screen to go back."))
                        .font(.footnote).foregroundStyle(.secondary).multilineTextAlignment(.center).padding(.horizontal, 32)
                    if case .failed(let message) = session.phase {
                        Text(message).font(.footnote).foregroundStyle(.red).multilineTextAlignment(.center).padding(.horizontal, 32)
                    }
                }
                Spacer()
                Spacer()
            }
            .navigationTitle(L("PortQuarry"))
            .toolbar { ToolbarItem(placement: .topBarTrailing) { SettingsButton(showsSettings: $showsSettings) } }
        }
    }
}

/// Download, key entry, progress and file choice for the firmware; used on first launch and in Settings.
struct FirmwareControls: View {
    /// On the welcome page: a large main button and plain secondary ones, outside a list.
    var prominent = false
    @EnvironmentObject private var session: GuestSession
    @Environment(\.openURL) private var openURL
    @State private var copiedLink = false
    @ObservedObject private var installer = FirmwareInstaller.shared
    @State private var confirmsReinstall = false

    /// Archives have no reliable uniform type, so any file can be picked. They are large, so they
    /// are opened in place rather than copied.
    private func pickFirmware() {
        FilePicker.present(asCopy: false) { [session, installer] url in
            switch url.pathExtension.lowercased() {
            case "ipa":
                // An app chosen here by mistake goes where Add App would put it.
                session.addApplicationInBackground(url, moving: false)
            case "ipsw":
                session.switchTo { installer.install(package: url, removeWhenDone: false) }
            default:
                session.switchTo { session.importPickedFirmware(url) }
            }
        }
    }

    private var busy: Bool {
        if installer.isWorking { return true }
        switch session.phase {
        case .idle, .failed, .running: return false
        default: return true
        }
    }

    var body: some View {
        Group {
            if session.bundledFirmware == nil {
                controls
            }
            ForEach(session.firmwareArchives, id: \.self) { archive in
                Button(LF("Import %@", archive.lastPathComponent)) { session.switchTo { session.importFirmware(archive) } }
                    .disabled(busy)
            }
            if case .importing(let progress) = session.phase {
                ProgressView(value: progress) { Text(L("Importing firmware")) }
            }
            if case .installing(let label, let progress) = session.phase {
                ProgressView(value: progress) { Text(label) }
            }
        }
        .alert(L("Reinstall iOS 6.0?"), isPresented: $confirmsReinstall) {
            Button(L("Reinstall")) { installer.reinstall() }
            Button(L("Cancel"), role: .cancel) {}
        } message: {
            Text(reinstallMessage)
        }
    }

    private var reinstallMessage: String {
        let source = session.firmwarePackages.first.map { LF("PortQuarry installs iOS 6.0 again from %@.", $0.lastPathComponent) }
            ?? L("PortQuarry downloads iOS 6.0 from Apple again (930 MB; use Wi-Fi) and installs it in place of the current copy.")
        return source + " " + L("Your iOS 6 data, settings and added apps stay. iOS 6 stops while it installs and starts again when it is done; if the download or install fails, the current copy keeps working.")
    }

    @ViewBuilder private var controls: some View {
        switch installer.stage {
        case .downloading(let progress):
            ProgressView(value: progress) {
                Text(LF("Downloading from Apple · %lld of 930 MB", Int(progress * 930)))
            }
            Button(L("Pause"), role: .cancel) { installer.cancel() }
        case .lookingUpKey:
            ProgressView(L("Looking up the firmware key"))
        case .needsKey(let reason):
            Text(LF("The firmware key could not be looked up: %@ Paste the root file system key for iPhone3,1 10A403.", reason))
                .font(.footnote).foregroundStyle(.secondary)
            TextField(L("72 hexadecimal characters"), text: $installer.manualKey)
                .font(.footnote.monospaced()).textInputAutocapitalization(.never).autocorrectionDisabled()
                .textFieldStyle(.roundedBorder)
            Button(L("Continue")) { installer.continueWithManualKey() }
        default:
            if prominent && busy {
                // Unpacking: the progress below is all there is to see.
                EmptyView()
            } else {
                choices
            }
        }
    }

    /// The same file from Apple, for people who would rather download it themselves (in Safari, on a
    /// computer): copy its address or open it in Safari, then choose the downloaded file here.
    @ViewBuilder private var selfDownload: some View {
        let copy = Button {
            UIPasteboard.general.url = FirmwareInstaller.source
            copiedLink = true
            DispatchQueue.main.asyncAfter(deadline: .now() + 2) { copiedLink = false }
        } label: {
            Label(copiedLink ? L("Copied") : L("Copy Link"), systemImage: copiedLink ? "checkmark" : "doc.on.doc")
        }
        let safari = Button {
            openURL(FirmwareInstaller.source)
        } label: {
            Label(prominent ? L("Safari") : L("Open in Safari"), systemImage: "safari")
        }
        if prominent {
            VStack(spacing: 8) {
                Text(L("Or download the .ipsw file yourself: copy the link or open it in Safari, then choose the downloaded file."))
                    .font(.footnote).foregroundStyle(.secondary).multilineTextAlignment(.center)
                HStack(spacing: 8) {
                    copy
                    safari
                    Button {
                        pickFirmware()
                    } label: {
                        Label(L("Choose File"), systemImage: "folder")
                    }
                }
                .lineLimit(1)
                .buttonStyle(.bordered).controlSize(.small).font(.footnote)
            }
            .padding(.top, 6)
            .disabled(busy)
        } else {
            copy.disabled(busy)
            safari.disabled(busy)
        }
    }

    @ViewBuilder private var choices: some View {
        Group {
            if case .failed(let message) = installer.stage {
                Text(message).font(.footnote).foregroundStyle(.red)
            } else if let message = session.firmwareError {
                Text(message).font(.footnote).foregroundStyle(.red)
            }
            if let firmware = session.firmware {
                // Firmware from an older PortQuarry lacks parts; then this is the way to fix it.
                if GuestSession.hasAllKeyboards(firmware) {
                    Button(L("Reinstall iOS 6.0…")) { confirmsReinstall = true }.disabled(busy)
                } else {
                    Button { confirmsReinstall = true } label: {
                        Label(L("Reinstall iOS 6.0…"), systemImage: "arrow.down.circle.fill").frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent).disabled(busy)
                }
            }
            if session.firmware == nil {
                if prominent {
                    Button { installer.download() } label: {
                        Label(L("Download iOS 6.0"), systemImage: "arrow.down.circle.fill")
                            .font(.headline).frame(maxWidth: .infinity).padding(.vertical, 6)
                    }
                    .buttonStyle(.borderedProminent).controlSize(.large).disabled(busy)
                } else {
                    Button(L("Download iOS 6.0 from Apple")) { installer.download() }.disabled(busy)
                }
                ForEach(session.firmwarePackages, id: \.self) { package in
                    Button(LF("Install from %@", package.lastPathComponent)) { installer.install(package: package, removeWhenDone: false) }
                        .disabled(busy)
                }
                selfDownload
            }
            // On the welcome page the file choice sits with the other do-it-yourself buttons.
            if !(prominent && session.firmware == nil) {
                Button(session.firmware == nil ? L("Choose a Firmware File…") : L("Replace Firmware from a File…")) { pickFirmware() }
                    .disabled(busy)
            }
        }
    }
}

struct ScreenView: View {
    @EnvironmentObject private var session: GuestSession
    @Environment(\.colorScheme) private var colorScheme
    @AppStorage("guestNetwork") private var network = false
    @AppStorage("sound") private var sound = true
    /// The first lock screen says how to get past it, until it has been unlocked or Home pressed.
    @AppStorage("homeHintDone") private var homeHintDone = false
    let title: String
    @Binding var showsSettings: Bool
    private let guestSize = CGSize(width: 320, height: 480)

    /// The boot logo stays up until the first guest frame arrives. It then grows
    /// and fades into that frame, as the original iOS 6 startup did.
    private enum BootPresentation { case hidden, showing, revealing }
    @State private var bootPresentation = BootPresentation.hidden
    @State private var bootReveal: CGFloat = 0
    @State private var bootGeneration = 0
    private let bootRevealDuration: Double = 0.9

    var body: some View {
        VStack(spacing: 12) {
            HStack {
                Text(title).font(.headline)
                HStack(spacing: 4) {
                    Text("\(session.framesPerSecond) fps").font(.caption.monospacedDigit())
                    if session.jitActive {
                        Text("JIT").font(.caption2.weight(.semibold))
                            .accessibilityLabel(Text(L("JIT active")))
                    }
                }
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: true, vertical: false)
                Spacer()
                SettingsButton(showsSettings: $showsSettings)
            }
            .padding(.leading).padding(.trailing, 6)
            GeometryReader { geometry in
                let scale = min(geometry.size.width / guestSize.width, geometry.size.height / guestSize.height)
                let size = CGSize(width: guestSize.width * scale, height: guestSize.height * scale)
                ZStack {
                    Color.black
                    if session.showsGuest {
                        GuestSurface { phase, finger, location, time in
                            touch(phase, finger: finger, at: location, scale: scale, time: time)
                        }
                        .accessibilityHidden(true)
                        .allowsHitTesting(bootPresentation == .hidden)
                    }
                    if bootPresentation != .hidden {
                        BootScreen(reveal: bootReveal)
                    }
                }
                .frame(width: size.width, height: size.height)
                .position(x: geometry.size.width / 2, y: geometry.size.height / 2)
            }
            // Only over SpringBoard itself: an app in front has its own title.
            if session.runsHome, !homeHintDone, title == "iOS 6" {
                Text(L("Slide to unlock."))
                    .font(.footnote).foregroundStyle(.secondary).multilineTextAlignment(.center)
                    .padding(.horizontal, 24)
            }
            Button {
                homeHintDone = true
                if session.runsHome {
                    session.returnHome()
                } else {
                    // An app opened by itself has no SpringBoard to go back to: the button opens the Home screen.
                    session.switchTo { session.runHome(network: network, sound: sound) }
                }
            } label: {
                HomeButtonFace()
            }
            .buttonStyle(HomeButtonStyle())
            .accessibilityLabel(Text(L("Home")))
            .padding(.bottom, 8)
        }
        .background(chromeBackground.ignoresSafeArea())
        .onAppear {
            if session.showsGuest {
                dismissBootScreen()
            } else {
                showBootScreen()
            }
        }
        .onChange(of: session.showsGuest) { showing in
            if showing {
                revealBootScreen()
            } else {
                // Starting or restarting the guest: the spinner used to replace the frame.
                showBootScreen()
            }
        }
        .onDisappear { dismissBootScreen() }
    }

    /// The page around the guest screen. Black mode is charcoal, white mode is
    /// the same soft white as an iOS 6 settings page.
    private var chromeBackground: Color {
        colorScheme == .dark ? Color(white: 0.08) : Color(white: 0.96)
    }

    private func showBootScreen() {
        bootGeneration += 1
        bootReveal = 0
        bootPresentation = .showing
    }

    private func revealBootScreen() {
        guard bootPresentation == .showing else { return }
        bootPresentation = .revealing
        bootGeneration += 1
        let generation = bootGeneration
        withAnimation(.easeInOut(duration: bootRevealDuration)) {
            bootReveal = 1
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + bootRevealDuration) {
            guard bootGeneration == generation else { return }
            bootPresentation = .hidden
            bootReveal = 0
        }
    }

    private func dismissBootScreen() {
        bootGeneration += 1
        bootReveal = 0
        bootPresentation = .hidden
    }

    @State private var touchStart: CGPoint?

    @State private var touchFinger: UInt32?

    private func touch(_ phase: String, finger: UInt32, at location: CGPoint, scale: CGFloat, time: TimeInterval) {
        // The guest screen has two pixels per point, so fractions of a point matter in a slow drag.
        let x = min(319.99, max(0, location.x / scale))
        let y = min(479.99, max(0, location.y / scale))
        session.touch(phase, finger: finger, x: x, y: y, at: time)
        // The Home hint follows the first finger only.
        guard touchFinger == nil ? phase == "down" : touchFinger == finger else { return }
        touchFinger = phase == "up" || phase == "cancel" ? nil : finger
        switch phase {
        case "down":
            touchStart = CGPoint(x: x, y: y)
        case "up":
            if let start = touchStart, start.y >= 380, x - start.x >= 150 { homeHintDone = true }
            touchStart = nil
        case "cancel":
            touchStart = nil
        default: break
        }
    }
}

/// The guest's screen: shows its frames and takes its touches.
private struct GuestSurface: UIViewRepresentable {
    let send: (String, UInt32, CGPoint, TimeInterval) -> Void

    func makeUIView(context: Context) -> Surface {
        let view = Surface()
        // Games such as Minecraft PE walk with one finger and look around with another.
        view.isMultipleTouchEnabled = true
        view.isOpaque = true
        view.layer.contentsGravity = .resize
        GuestSession.shared.display = view
        GuestSession.shared.directLayer = view.frames
        return view
    }

    func updateUIView(_ view: Surface, context: Context) {
        view.send = send
    }

    final class Surface: UIView, GuestDisplay {
        var send: ((String, UInt32, CGPoint, TimeInterval) -> Void)?
        /// The id the guest knows each finger by.
        private var fingers: [ObjectIdentifier: UInt32] = [:]
        private var nextFinger: UInt32 = 0
        /// Shows the frames. The guest's thread sets its contents itself unless direct
        /// presentation is off (`GuestSession.presentsDirectly`).
        let frames = CALayer()

        override init(frame: CGRect) {
            super.init(frame: frame)
            frames.contentsGravity = .resize
            frames.isOpaque = true
            layer.addSublayer(frames)
        }

        required init?(coder: NSCoder) {
            fatalError("init(coder:) is not used")
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            frames.frame = bounds
            CATransaction.commit()
        }

        func show(_ frame: CGImage?) {
            guard frame == nil || !GuestSession.presentsDirectly else { return }
            GuestSession.present(frame, on: frames)
        }

        override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
            forward("down", touches)
        }

        override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
            forward("move", touches)
        }

        override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
            forward("up", touches)
        }

        override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
            forward("cancel", touches)
        }

        private func forward(_ phase: String, _ touches: Set<UITouch>) {
            for touch in touches.sorted(by: { $0.timestamp < $1.timestamp }) {
                let key = ObjectIdentifier(touch)
                if phase == "down" {
                    nextFinger &+= 1
                    fingers[key] = nextFinger
                }
                guard let finger = fingers[key] else { continue }
                if phase == "up" || phase == "cancel" { fingers[key] = nil }
                send?(phase, finger, touch.location(in: self), touch.timestamp)
            }
        }
    }
}

/// The iPhone 4's Home button, following the `home_bar` view from The OldOS
/// Project: a 65-point glossy disc with a grey ring, a rounded-square glyph and
/// a small shadow. Black mode keeps OldOS's black colours; white mode uses the
/// same construction with white glass, like a white iPhone 4.
struct HomeButtonFace: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.homeButtonPressed) private var isPressed

    var body: some View {
        let light = colorScheme == .light
        let base: Color = light ? .white : .black
        ZStack {
            Circle().fill(base).frame(width: 65, height: 65)
                .overlay(Circle().stroke(Color.gray.opacity(0.35), lineWidth: 1))
            Circle()
                .fill(LinearGradient(gradient: Gradient(colors: [base, base, base, Color.gray.opacity(0.35)]),
                                     startPoint: .top, endPoint: .bottom))
                .frame(width: 65, height: 65)
                .scaleEffect(isPressed ? 0.90 : 0.93)
                .shadow(color: Color.gray.opacity(isPressed ? 0.2 : 0.3), radius: 4, x: 0, y: 1)
                .offset(y: isPressed ? 0.75 : 0)
            RoundedRectangle(cornerRadius: 4).fill(base).frame(width: 20, height: 20)
                .overlay(RoundedRectangle(cornerRadius: 4).stroke(Color.gray.opacity(0.65), lineWidth: 1.75))
        }
        .frame(width: 72, height: 72)
        .contentShape(Circle())
        .animation(.easeOut(duration: 0.08), value: isPressed)
        .onAppear { HomeButtonHaptics.shared.prepare() }
        .onChange(of: isPressed) { pressed in
            HomeButtonHaptics.shared.setPressed(pressed)
        }
    }
}

private struct HomeButtonPressedKey: EnvironmentKey {
    static let defaultValue = false
}

private extension EnvironmentValues {
    var homeButtonPressed: Bool {
        get { self[HomeButtonPressedKey.self] }
        set { self[HomeButtonPressedKey.self] = newValue }
    }
}

/// Taptic feedback for the Home button. OldOS's `home_bar` answers touch-down
/// with a heavy impact and release with a medium one. Warming both generators
/// beforehand keeps the press crisp, like the Taptic Engine response of a
/// solid-state Home button; the softer release impact lets the downstroke lead.
final class HomeButtonHaptics {
    static let shared = HomeButtonHaptics()
    private let press = UIImpactFeedbackGenerator(style: .heavy)
    private let release = UIImpactFeedbackGenerator(style: .medium)
    private var isPressed = false

    private init() {}

    func prepare() {
        press.prepare()
        release.prepare()
    }

    func setPressed(_ pressed: Bool) {
        guard pressed != isPressed else { return }
        isPressed = pressed
        if pressed {
            press.prepare()
            press.impactOccurred(intensity: 1.0)
            release.prepare()
        } else {
            release.impactOccurred(intensity: 0.65)
            press.prepare()
        }
    }
}

struct HomeButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.environment(\.homeButtonPressed, configuration.isPressed)
    }
}
