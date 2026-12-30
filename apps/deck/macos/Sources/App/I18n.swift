// Translations: texts live in Resources/i18n/<language>.lproj/Localizable.strings (build-app.sh puts them into the app).
// The language follows macOS among those the app has; a missing key falls back to English, then to the key itself.
// panel.* keys also go to the Atoll tab (atoll-panel.html reads them from /i18n) — see panelStrings().
import Foundation

/// The UI language: the first of the macOS languages that has a translation.
let uiLanguage = Bundle.main.preferredLocalizations.first ?? "en"
private let uiLocale = Locale(identifier: uiLanguage)

private func table(_ lang: String) -> [String: String] {
    guard let path = Bundle.main.path(forResource: "Localizable", ofType: "strings", inDirectory: nil, forLocalization: lang)
    else { return [:] }
    return NSDictionary(contentsOfFile: path) as? [String: String] ?? [:]
}
private let strings: [String: String] = table("en").merging(table(uiLanguage)) { $1 }

/// The translation for a key; with arguments — like String(format:).
func L(_ key: String, _ args: CVarArg...) -> String {
    let f = strings[key] ?? key
    return args.isEmpty ? f : String(format: f, locale: uiLocale, arguments: args)
}

/// The translation if there is one, otherwise the fallback text (e.g. a preset title from the station).
func L(_ key: String, or fallback: String) -> String { strings[key] ?? fallback }

/// Texts for the Atoll tab: panel.* keys without the prefix.
func panelStrings() -> [String: String] {
    var out: [String: String] = [:]
    for (k, v) in strings where k.hasPrefix("panel.") { out[String(k.dropFirst(6))] = v }
    return out
}
