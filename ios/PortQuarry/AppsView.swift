import SwiftUI
import UIKit

/// The app list behind Settings → Your apps. Each row shows the app's icon, display name and
/// bundle identifier; tapping it opens the details, data and removal controls for that app.
struct AppsView: View {
    let canOpen: Bool
    let openApplication: (URL) -> Void

    @EnvironmentObject private var session: GuestSession
    @AppStorage("guestNetwork") private var network = false
    @AppStorage("sound") private var sound = true

    var body: some View {
        let applications = session.applications
        List {
            Section {
                ForEach(applications, id: \.self) { application in
                    NavigationLink {
                        AppDetailsView(application: application, canOpen: canOpen) {
                            openApplication(application)
                        }
                    } label: {
                        AppSummaryRow(application: application)
                    }
                    .swipeActions(allowsFullSwipe: false) {
                        if session.isRemovableApplication(application) {
                            Button(L("Remove"), role: .destructive) {
                                do {
                                    try session.removeApplication(application, network: network, sound: sound)
                                    session.applicationError = nil
                                } catch {
                                    session.applicationError = error.localizedDescription
                                }
                            }
                        }
                    }
                }
            } footer: {
                Text(L("BuzzBee comes with PortQuarry. Add a decrypted .ipa built for iOS 6 or earlier; added apps also appear on the second Home page the next time the Home screen starts."))
            }
            Section {
                if let name = session.addingApplication {
                    HStack(spacing: 8) {
                        ProgressView()
                        Text(LF("Adding %@…", name)).foregroundStyle(.secondary)
                    }
                } else {
                    // The picker hands over its own copy, so files in iCloud or other providers work too.
                    Button {
                        session.applicationError = nil
                        FilePicker.present(asCopy: true) { url in
                            session.addApplicationInBackground(url, moving: true)
                        }
                    } label: {
                        Label(L("Add App…"), systemImage: "plus")
                    }
                }
                if let error = session.applicationError {
                    Text(error).font(.footnote).foregroundStyle(.red)
                }
            }
        }
        .navigationTitle(L("Your apps"))
        .navigationBarTitleDisplayMode(.inline)
        .disabled(session.isChangingAppData)
    }
}

/// One app in the list. The IPA or .app bundle is read off the main thread, so a large archive
/// does not stall scrolling; the file name stands in until the display name arrives.
private struct AppSummaryRow: View {
    let application: URL
    @State private var summary: AppSummary?
    @State private var failed = false

    var body: some View {
        HStack(spacing: 12) {
            AppIcon(image: summary?.icon)
            VStack(alignment: .leading, spacing: 2) {
                Text(summary?.name ?? application.deletingPathExtension().lastPathComponent)
                    .font(.body)
                    .lineLimit(1)
                Text(summary?.identifier ?? (failed ? L("Unknown") : "…"))
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
        }
        .padding(.vertical, 4)
        .onAppear(perform: load)
    }

    private func load() {
        if let cached = AppSummaryCache.summary(for: application) {
            summary = cached
            return
        }
        DispatchQueue.global(qos: .userInitiated).async {
            let loaded = AppSummaryReader.read(application)
            if let loaded {
                AppSummaryCache.store(loaded, for: application)
            }
            DispatchQueue.main.async {
                if let loaded {
                    summary = loaded
                } else {
                    failed = true
                }
            }
        }
    }
}

/// The app's own Home screen image, clipped to the rounded square iOS uses for app icons.
/// A neutral placeholder is shown while the image loads, or when the bundle has none.
private struct AppIcon: View {
    let image: UIImage?

    var body: some View {
        ZStack {
            if let image {
                Image(uiImage: image)
                    .resizable()
                    .interpolation(.high)
                    .scaledToFit()
            } else {
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .fill(Color(.tertiarySystemFill))
                Image(systemName: "app.fill")
                    .font(.title2)
                    .foregroundStyle(.secondary)
            }
        }
        .frame(width: 52, height: 52)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(Color.primary.opacity(0.08), lineWidth: 0.5)
        )
        .accessibilityHidden(true)
    }
}

private struct AppSummary {
    let name: String
    let identifier: String
    let icon: UIImage?
}

private struct AppSummaryRecord: Decodable {
    let name: String
    let identifier: String
    let icon: Data?
}

/// Reads the app list row's contents in one call into the bundle reader.
private enum AppSummaryReader {
    static func read(_ application: URL) -> AppSummary? {
        var error = [CChar](repeating: 0, count: 1024)
        var payload = Data()
        let success = withUnsafeMutablePointer(to: &payload) { context in
            pq_app_summary(application.path, { context, bytes, length in
                guard let context, let bytes else { return }
                context.assumingMemoryBound(to: Data.self).pointee = Data(bytes: bytes, count: length)
            }, context, &error, error.count)
        }
        guard success, let record = try? PropertyListDecoder().decode(AppSummaryRecord.self, from: payload) else {
            return nil
        }
        return AppSummary(name: record.name, identifier: record.identifier,
                          icon: record.icon.flatMap { UIImage(data: $0) })
    }
}

private final class AppSummaryBox {
    let summary: AppSummary

    init(_ summary: AppSummary) {
        self.summary = summary
    }
}

/// Keeps icons and names between visits to the list. The archive's modification date and size
/// are part of the key, so replacing an app under the same filename reads it again.
private enum AppSummaryCache {
    private static let cache = NSCache<NSString, AppSummaryBox>()

    private static func key(for application: URL) -> NSString {
        let values = try? application.resourceValues(forKeys: [.contentModificationDateKey, .fileSizeKey])
        let modified = values?.contentModificationDate?.timeIntervalSince1970 ?? 0
        return "\(application.path)|\(modified)|\(values?.fileSize ?? 0)" as NSString
    }

    static func summary(for application: URL) -> AppSummary? {
        cache.object(forKey: key(for: application))?.summary
    }

    static func store(_ summary: AppSummary, for application: URL) {
        cache.setObject(AppSummaryBox(summary), forKey: key(for: application))
    }
}
