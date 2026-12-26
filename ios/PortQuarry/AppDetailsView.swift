import SwiftUI
import UIKit

enum AppDataAction: UInt32, Identifiable {
    case export, `import`, clear

    var id: UInt32 { rawValue }
    var title: String {
        switch self {
        case .export: return L("Export Data")
        case .import: return L("Import Data")
        case .clear: return L("Clear Data")
        }
    }
}

struct AppDataError: LocalizedError {
    var errorDescription: String?

    init(_ message: String) { errorDescription = message }
}

private struct AppDetails {
    let name: String
    let identifier: String
    let version: String
    let minimumOS: String
    let dataSize: Int64?
    let canImport: Bool

    static func read(_ application: URL, volume: URL, storage: URL) throws -> Self {
        var error = [CChar](repeating: 0, count: 1024)
        var payload = Data()
        let success = withUnsafeMutablePointer(to: &payload) { context in
            pq_app_details(application.path, volume.path, storage.path, { context, bytes, length in
                guard let context, let bytes else { return }
                context.assumingMemoryBound(to: Data.self).pointee = Data(bytes: bytes, count: length)
            }, context, &error, error.count)
        }
        guard success else { throw AppDataError(String(cString: error)) }
        let fields = try PropertyListDecoder().decode([String].self, from: payload)
        guard fields.count == 6 else { throw AppDataError(L("Could not read app details")) }
        return Self(name: fields[0], identifier: fields[1], version: fields[2], minimumOS: fields[3],
                    dataSize: Int64(fields[4]), canImport: fields[5] == "true")
    }
}

struct AppDetailsView: View {
    let application: URL
    let canOpen: Bool
    let open: () -> Void

    @EnvironmentObject private var session: GuestSession
    @Environment(\.dismiss) private var dismiss
    @AppStorage("guestNetwork") private var network = false
    @AppStorage("sound") private var sound = true
    @State private var details: AppDetails?
    @State private var loading = true
    @State private var confirmation: AppDataAction?
    @State private var message: String?

    var body: some View {
        List {
            if let details {
                Section {
                    CompatibleLabeledContent(L("Name"), value: details.name)
                    CompatibleLabeledContent(L("Bundle Identifier"), value: details.identifier)
                    CompatibleLabeledContent(L("Version"), value: details.version.isEmpty ? L("Unknown") : details.version)
                    CompatibleLabeledContent(L("Minimum iOS"), value: details.minimumOS.isEmpty ? L("Unknown") : details.minimumOS)
                    CompatibleLabeledContent(L("App Data"), value: details.dataSize.map {
                        ByteCountFormatter.string(fromByteCount: $0, countStyle: .file)
                    } ?? L("No data yet"))
                }
            } else if loading {
                ProgressView()
            }
            Section {
                Button(L("Open"), action: open).disabled(!canOpen)
                if let details {
                    NavigationLink {
                        CompatibilityView(identifier: details.identifier, version: details.version)
                    } label: {
                        Text(L("Compatibility"))
                    }.disabled(details.dataSize == nil)
                    NavigationLink {
                        GuestFilesView(identifier: details.identifier, backups: false)
                    } label: {
                        Text(L("App Files"))
                    }.disabled(details.dataSize == nil)
                    NavigationLink {
                        GuestFilesView(identifier: details.identifier, backups: true)
                    } label: {
                        Text(L("Backups"))
                    }.disabled(details.dataSize == nil)
                    Button(L("Export Data")) { change(.export, details: details) }
                        .disabled(details.dataSize == nil)
                    Button(L("Import Data")) { confirmation = .import }
                        .disabled(details.dataSize == nil || !details.canImport)
                    Button(L("Clear Data"), role: .destructive) { confirmation = .clear }
                        .disabled(details.dataSize == nil)
                }
                if session.isRemovableApplication(application) {
                    Button(L("Remove"), role: .destructive) {
                        do {
                            try session.removeApplication(application, network: network, sound: sound)
                            dismiss()
                        } catch {
                            message = error.localizedDescription
                        }
                    }
                }
            } footer: {
                if let details, details.dataSize != nil, !details.canImport {
                    Text(LF("To import, place the backup in Files → On My iPhone or iPad → PortQuarry → App Data → %@.", details.identifier))
                }
            }
            if let message {
                Text(message).font(.footnote)
            }
            if session.isChangingAppData {
                ProgressView()
            }
        }
        .disabled(session.isChangingAppData || session.hasPendingStart)
        .navigationTitle(details?.name ?? application.deletingPathExtension().lastPathComponent)
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { load() }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didBecomeActiveNotification)) { _ in
            if !session.isChangingAppData { load() }
        }
        .alert(confirmation?.title ?? "", isPresented: Binding(
            get: { confirmation != nil },
            set: { if !$0 { confirmation = nil } }
        ), presenting: confirmation) { action in
            Button(L("Cancel"), role: .cancel) {}
            Button(action.title, role: .destructive) {
                if let details { change(action, details: details) }
            }
        } message: { action in
            Text(action == .import
                ? L("This replaces the app’s current data for each folder included in the backup.")
                : L("This deletes the app’s Documents and Library data. The app stays installed."))
        }
    }

    private func load() {
        let volume = session.rustDataDirectory
        let storage = session.documents
        session.readAppData {
            let result = Result { try AppDetails.read(application, volume: volume, storage: storage) }
            DispatchQueue.main.async {
                loading = false
                switch result {
                case .success(let value): details = value
                case .failure(let error): message = error.localizedDescription
                }
            }
        }
    }

    private func change(_ action: AppDataAction, details: AppDetails) {
        message = nil
        session.changeAppData(action, identifier: details.identifier, network: network, sound: sound) { result in
            switch result {
            case .success:
                switch action {
                case .export: message = LF("Exported to Files → On My iPhone or iPad → PortQuarry → App Data → %@.", details.identifier)
                case .import: message = L("App data imported.")
                case .clear: message = L("App data cleared.")
                }
            case .failure(let error): message = error.localizedDescription
            }
            load()
        }
    }
}
