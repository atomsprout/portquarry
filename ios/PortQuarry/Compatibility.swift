import SwiftUI
import UIKit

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
