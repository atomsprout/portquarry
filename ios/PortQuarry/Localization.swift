import Foundation

/// Marks the bundle that contains PortQuarry's own localizations.
///
/// The app can run from inside another host (LiveContainer and Gnoix replace or wrap
/// `Bundle.main`), so lookups use the bundle of this class instead.
private final class PortQuarryLocalizationToken: NSObject {}

enum PQLocalization {
    static let bundle = Bundle(for: PortQuarryLocalizationToken.self)
}

/// Looks up a string in PortQuarry's localizations. The English source text is the key, and
/// English is also the fallback when a key has no translation.
func L(_ key: String) -> String {
    NSLocalizedString(key, tableName: nil, bundle: PQLocalization.bundle, value: key, comment: "")
}

/// Formats a localized string, for messages that contain values at runtime.
func LF(_ format: String, _ arguments: CVarArg...) -> String {
    String(format: L(format), locale: Locale.current, arguments: arguments)
}
