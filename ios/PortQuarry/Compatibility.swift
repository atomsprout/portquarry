import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// `NavigationStack` from iOS 16, with a stack-style `NavigationView` on iOS 15.
struct CompatibleNavigationStack<Content: View>: View {
    @ViewBuilder var content: () -> Content

    var body: some View {
        if #available(iOS 16, *) {
            NavigationStack(root: content)
        } else {
            NavigationView(content: content).navigationViewStyle(.stack)
        }
    }
}

/// `LabeledContent` from iOS 16, with an equivalent row on iOS 15.
struct CompatibleLabeledContent: View {
    let title: String
    let value: String

    init(_ title: String, value: String) {
        self.title = title
        self.value = value
    }

    var body: some View {
        if #available(iOS 16, *) {
            LabeledContent(title, value: value)
        } else {
            HStack {
                Text(title).foregroundColor(.primary)
                Spacer()
                Text(value).foregroundColor(.secondary)
            }
        }
    }
}

/// `ShareLink` for a file from iOS 16, with a share sheet on iOS 15.
struct CompatibleShareLink<Label: View>: View {
    let item: URL
    @ViewBuilder var label: () -> Label

    var body: some View {
        if #available(iOS 16, *) {
            ShareLink(item: item, label: label)
        } else {
            Button(action: share, label: label)
        }
    }

    private func share() {
        Share.present(item)
    }
}

/// The system share sheet over whatever is on screen.
enum Share {
    static func present(_ item: URL) {
        let scene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        guard var top = scene?.windows.first(where: \.isKeyWindow)?.rootViewController else { return }
        while let presented = top.presentedViewController { top = presented }
        let sheet = UIActivityViewController(activityItems: [item], applicationActivities: nil)
        sheet.popoverPresentationController?.sourceView = top.view
        top.present(sheet, animated: true)
    }
}

/// The system file picker, presented from UIKit over whatever is on screen.
///
/// SwiftUI's `fileImporter` is not used: before iOS 17 only one of them works in a view hierarchy,
/// and Settings holds two (Add App and the firmware file), so there Add App could show nothing or
/// drop the chosen file.
enum FilePicker {
    private static var delegate: Delegate?

    /// - Parameter asCopy: the picker hands over a copy in the app's temporary folder, downloaded
    ///   first if it lives in iCloud or another provider; otherwise the original is opened in place.
    static func present(asCopy: Bool, completion: @escaping (URL) -> Void) {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let scene = scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
        guard var top = scene?.windows.first(where: \.isKeyWindow)?.rootViewController else { return }
        while let presented = top.presentedViewController, !presented.isBeingDismissed { top = presented }
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: asCopy)
        let delegate = Delegate(completion: completion)
        Self.delegate = delegate
        picker.delegate = delegate
        top.present(picker, animated: true)
    }

    private final class Delegate: NSObject, UIDocumentPickerDelegate {
        let completion: (URL) -> Void

        init(completion: @escaping (URL) -> Void) {
            self.completion = completion
        }

        func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
            FilePicker.delegate = nil
            if let url = urls.first { completion(url) }
        }

        func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
            FilePicker.delegate = nil
        }
    }
}
