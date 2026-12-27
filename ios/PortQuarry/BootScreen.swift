import SwiftUI

/// The app's appearance, chosen in Settings. Stored in UserDefaults under `storageKey`.
enum AppearanceMode: String, CaseIterable, Identifiable {
    case system
    case light
    case dark

    static let storageKey = "appearance"

    var id: String { rawValue }

    /// nil follows the device's appearance, including switching with the system.
    var colorScheme: ColorScheme? {
        switch self {
        case .system: return nil
        case .light: return .light
        case .dark: return .dark
        }
    }
}

/// The PortQuarry artwork is full-bleed because iOS applies its own app-icon
/// mask. Screens that show the artwork directly supply the same mask.
enum AppIconMask {
    /// The welcome page draws its 84-point icon with a 19-point corner. Using
    /// the same ratio at boot size gives the continuous rounded rectangle used
    /// by the app icon, rather than a square crop of the artwork.
    static let cornerRadiusRatio: CGFloat = 19.0 / 84.0
}

/// PortQuarry startup screen.
/// `reveal` drives the boot-to-system transition. At 0 the boot screen is at rest;
/// at 1 the logo has grown and faded away to show the guest's first frame.
struct BootScreen: View {
    @Environment(\.colorScheme) private var colorScheme
    var reveal: CGFloat = 0

    private let artworkWidth: CGFloat = 100.0 / 414.0
    private let verticalCenter: CGFloat = 0.5
    private let growth: CGFloat = 0.55

    var body: some View {
        GeometryReader { geometry in
            let dark = colorScheme == .dark
            let side = geometry.size.width * artworkWidth
            let mask = RoundedRectangle(
                cornerRadius: side * AppIconMask.cornerRadiusRatio,
                style: .continuous
            )
            ZStack {
                (dark ? Color.black : Color.white)
                Image("Logo")
                    .resizable()
                    .interpolation(.high)
                    .aspectRatio(1, contentMode: .fit)
                    .frame(width: side, height: side)
                    .clipShape(mask)
                    .scaleEffect(1 + growth * reveal)
                    .position(x: geometry.size.width / 2, y: geometry.size.height * verticalCenter)
            }
            .frame(width: geometry.size.width, height: geometry.size.height)
            .opacity(1 - reveal)
            .clipped()
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(L("Starting")))
    }
}
