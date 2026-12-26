import SwiftUI
import UniformTypeIdentifiers

private struct GuestEntry: Identifiable {
    let directory: Bool
    let name: String
    let size: Int64
    let modified: Date
    var id: String { name }
}

private struct FileRequest: Identifiable {
    let title: String
    let destructive: Bool
    let run: () -> Void
    var id: String { title }
}

private struct GuestExport: Identifiable {
    let url: URL
    var id: URL { url }
}

private struct ExportPicker: UIViewControllerRepresentable {
    let item: URL
    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        UIDocumentPickerViewController(forExporting: [item], asCopy: true)
    }
    func updateUIViewController(_ controller: UIDocumentPickerViewController, context: Context) {}
}

struct GuestFilesView: View {
    let identifier: String
    let backups: Bool
    @EnvironmentObject private var session: GuestSession
    @AppStorage("guestNetwork") private var network = false
    @AppStorage("sound") private var sound = true
    @State private var folder = ""
    @State private var rows = [GuestEntry]()
    @State private var name = ""
    @State private var clipboard: (String, String)?
    @State private var request: FileRequest?
    @State private var message: String?
    @State private var picking = false
    @State private var unzip = false
    @State private var export: GuestExport?
    @State private var temporary: URL?
    @State private var working = false

    private var writable: Bool {
        if identifier == "/firmware" { return false }
        if identifier == "/data" {
            return folder == "mobile/Media" || folder.hasPrefix("mobile/Media/") ||
                folder == "tmp" || folder.hasPrefix("tmp/")
        }
        return true
    }

    private func child(_ name: String) -> String { folder.isEmpty ? name : folder + "/" + name }

    var body: some View {
        List {
            if let message { Text(message).foregroundColor(.secondary) }
            if working { ProgressView() }
            if !backups && !folder.isEmpty {
                Section {
                    Button(L("Up One Folder")) {
                        folder = folder.split(separator: "/").dropLast().joined(separator: "/")
                        refresh()
                    }
                    if writable {
                        Button(L("Import File or Folder")) { unzip = false; picking = true }
                        Button(L("Extract ZIP Here")) { unzip = true; picking = true }
                        if let (operation, source) = clipboard {
                            Button(LF("Paste %@", (source as NSString).lastPathComponent)) {
                                let target = child(name.isEmpty ? (source as NSString).lastPathComponent : name)
                                guard !name.contains("/") else { message = L("Invalid name"); return }
                                perform(operation, target, source)
                            }
                            Button(L("Cancel Paste")) { clipboard = nil; name = "" }
                        }
                    }
                } header: { Text(folder).textCase(nil) }
            }
            if identifier == "/data" && !writable { Text(L("Edit files in mobile/Media or tmp.")).font(.footnote) }
            if backups || (!folder.isEmpty && writable) {
                Section {
                    TextField(backups ? L("Backup name") : L("Folder or paste name"), text: $name)
                        .autocapitalization(.none).disableAutocorrection(true)
                    Button(backups ? L("Create Backup") : L("New Folder")) {
                        perform(backups ? "backup" : "mkdir", backups ? name : child(name))
                    }.disabled(name.isEmpty || name.contains("/"))
                } footer: {
                    Text(L("Changes restart iOS 6. Existing names are never overwritten on import."))
                }
            }
            Section {
                if rows.isEmpty && !working { Text(backups ? L("No backups") : L("Empty folder")).foregroundColor(.secondary) }
                ForEach(rows) { row in
                    HStack {
                        if backups {
                            Button {
                                request = FileRequest(title: LF("Replace current data with %@?", row.name), destructive: true) {
                                    perform("restore", row.name)
                                }
                            } label: {
                                VStack(alignment: .leading) {
                                    Label(row.name, systemImage: "clock.arrow.circlepath")
                                    Text(row.modified.formatted()).font(.caption).foregroundColor(.secondary)
                                }
                            }
                        } else if row.directory {
                            Button { folder = child(row.name); refresh() } label: {
                                Label(row.name, systemImage: "folder")
                            }.buttonStyle(.borderless)
                        } else {
                            Label(row.name, systemImage: "doc")
                        }
                        Spacer()
                        if backups || !row.directory {
                            Text(ByteCountFormatter.string(fromByteCount: row.size, countStyle: .file))
                                .font(.caption).foregroundColor(.secondary)
                        }
                        if !backups && !folder.isEmpty && writable {
                            Menu {
                                if !row.directory { Button(L("Export")) { save(row.name) } }
                                Button(L("Copy")) { clipboard = ("copy", child(row.name)); name = "" }
                                Button(L("Move")) { clipboard = ("move", child(row.name)); name = "" }
                                Button(L("Delete"), role: .destructive) {
                                    request = FileRequest(title: LF("Delete %@ and its contents?", row.name), destructive: true) {
                                        perform("delete", child(row.name))
                                    }
                                }
                            } label: { Image(systemName: "ellipsis.circle") }
                        }
                    }
                }
            }
        }
        .disabled(working)
        .navigationTitle(backups ? L("Backups") : identifier == "/data" ? L("Guest Data") : identifier == "/firmware" ? L("Firmware") : L("App Files"))
        .onAppear { refresh() }
        .fileImporter(isPresented: $picking, allowedContentTypes: unzip ? [.zip] : [.item, .folder]) { result in
            do {
                let url = try result.get()
                let dest = unzip ? folder : child(url.lastPathComponent)
                request = FileRequest(title: LF("Import %@ into %@?", url.lastPathComponent, folder), destructive: false) {
                    let access = url.startAccessingSecurityScopedResource()
                    perform(unzip ? "unzip" : "import", dest, url.path) {
                        if access { url.stopAccessingSecurityScopedResource() }
                    }
                }
            } catch { message = error.localizedDescription }
        }
        .alert(request?.title ?? "", isPresented: Binding(get: { request != nil }, set: { if !$0 { request = nil } }),
               presenting: request) { item in
            Button(L("Cancel"), role: .cancel) {}
            Button(L("Continue"), role: item.destructive ? .destructive : nil, action: item.run)
        }
        .sheet(item: $export, onDismiss: cleanUp) { item in ExportPicker(item: item.url) }
    }

    private func cleanUp() {
        if let temporary { try? FileManager.default.removeItem(at: temporary) }
        temporary = nil
    }

    private func save(_ name: String) {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false)
            temporary = dir
            perform("export", child(name), dir.appendingPathComponent(name).path)
        } catch { message = error.localizedDescription }
    }

    private func refresh() { perform(backups ? "backups" : "list", folder) }

    private func perform(_ op: String, _ path: String, _ other: String = "", done: @escaping () -> Void = {}) {
        working = true
        message = nil
        let volume = session.rustDataDirectory.path
        let storage = identifier == "/firmware" ? (session.firmware?.path ?? "") : session.documents.path
        let listing = op == "list" || op == "backups"
        session.fileOperation(writing: !listing && op != "export", network: network, sound: sound, work: {
            try guestCommand(op, volume, storage, identifier, path, other)
        }) { result in
            done()
            working = false
            do {
                let fields = try result.get()
                if listing {
                    var parsed: [GuestEntry] = []
                    parsed.reserveCapacity(fields.count / 4)
                    for i in stride(from: 0, to: fields.count, by: 4) {
                        let directory: Bool = fields[i] == "d"
                        let name: String = fields[i+1]
                        let size: Int64 = Int64(fields[i+2]) ?? 0
                        let modified: Date = Date(timeIntervalSince1970: Double(fields[i+3]) ?? 0)
                        parsed.append(GuestEntry(directory: directory, name: name, size: size, modified: modified))
                    }
                    rows = parsed
                } else if op == "export" {
                    export = GuestExport(url: URL(fileURLWithPath: other))
                } else {
                    name = ""
                    clipboard = nil
                    refresh()
                }
            } catch {
                if listing { rows = [] }
                if op == "export" { cleanUp() }
                message = error.localizedDescription
            }
        }
    }
}

private func guestCommand(_ op: String, _ volume: String, _ storage: String, _ identifier: String,
                          _ path: String, _ other: String) throws -> [String] {
    var bytes = Data()
    var error = [CChar](repeating: 0, count: 1024)
    let ok = withUnsafeMutablePointer(to: &bytes) { pointer in
        pq_app_files(op, volume, storage, identifier, path, other, { context, data, count in
            guard let context, let data else { return }
            context.assumingMemoryBound(to: Data.self).pointee = Data(bytes: data, count: count)
        }, pointer, &error, error.count)
    }
    guard ok else { throw AppDataError(String(cString: error)) }
    return try PropertyListDecoder().decode([String].self, from: bytes)
}

struct CompatibilityView: View {
    let identifier: String
    let version: String
    @EnvironmentObject private var session: GuestSession
    @AppStorage("guestNetwork") private var network = false
    @AppStorage("sound") private var sound = true
    @State private var fields = ["", "", "", ""]
    @State private var loaded = false
    @State private var message = ""

    var body: some View {
        Form {
            Section {
                Picker(L("Language"), selection: $fields[0]) {
                    Text(L("System")).tag("")
                    ForEach(["en","zh-Hans","zh-Hant","ja","ko","fr","de","es","it","pt","ru","nl","pl","tr","sv","ar"], id: \.self) { code in
                        Text(Locale.current.localizedString(forIdentifier: code) ?? code).tag(code)
                    }
                }
                Picker(L("Region"), selection: $fields[1]) {
                    Text(L("System")).tag("")
                    ForEach(Locale.isoRegionCodes.filter { $0.count == 2 }, id: \.self) { code in
                        Text(Locale.current.localizedString(forRegionCode: code) ?? code).tag(code)
                    }
                }
                Picker(L("Frame-paced Touch"), selection: $fields[2]) {
                    Text(L("Automatic")).tag("")
                    Text(L("On")).tag("on")
                    Text(L("Off")).tag("off")
                }
                if identifier == "com.rovio.angrybirdsrio" && version == "2.4.0" {
                    Toggle(isOn: Binding(get: { fields[3].isEmpty },
                                         set: { fields[3] = $0 ? "" : "off" })) {
                        Text(L("Rio 2.4.0 HD Textures"))
                    }
                }
            } footer: {
                Text(L("System follows iOS 6 settings. Automatic touch pacing is on for Minecraft PE. Saving restarts iOS 6."))
            }
            Section {
                Button(L("Save")) { update(true) }
                Button(L("Reset to Defaults")) { fields = ["", "", "", ""]; update(true) }
            }.disabled(!loaded || session.isChangingAppData)
            if !message.isEmpty { Text(message) }
        }
        .navigationTitle(L("Compatibility"))
        .onAppear { if !loaded { update(false) } }
    }

    private func update(_ save: Bool) {
        let volume = session.rustDataDirectory.path
        let storage = session.documents.path
        let value = fields.joined(separator: "|")
        session.fileOperation(writing: save, network: network, sound: sound, work: {
            try guestCommand(save ? "configure" : "settings", volume, storage, identifier, "", value)
        }) { result in
            do {
                let response = try result.get()
                if !save {
                    guard response.count == 4 else { throw AppDataError(L("Invalid compatibility settings")) }
                    fields = response
                    loaded = true
                }
                message = save ? L("Settings saved.") : ""
            } catch { message = error.localizedDescription }
        }
    }
}
