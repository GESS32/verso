import Foundation

/// What to show on the notch: no text on a closed notch (sneak peek is off) — a symbol on the left, a ring on the
/// right. The same snapshot is what the menu, the panel and the surfaces (apps/deck/macos/Sources/Integrations/AtollIntegration.swift)
/// show, so nobody builds a second one.
struct DeckSnapshot {
    var state: PCState?
    var stats: PCStats?
    var busy: String?                            // an action runs (the text — for the tab without buttons)
    var busyIcon: String?                        // the action's symbol
    var progress: Double?                        // 0…1 — against the action's expected duration
    var hot = false                              // the GPU was busy recently — the notch is worth showing
    var done: (title: String, icon: Data?)?      // what has just ended, for a few seconds; a picture — with its thumbnail
}

/// The palette — the same two as in the iPhone app (dark variants: the notch is always black). The tab's colors —
/// atoll-panel.css, [data-palette].
enum Palette: String, CaseIterable {
    case emberRed, graphiteSilver
    static var current: Palette {
        get { UserDefaults.standard.string(forKey: "palette").flatMap(Palette.init) ?? .emberRed }
        set { UserDefaults.standard.set(newValue.rawValue, forKey: "palette") }
    }
    var title: String { self == .emberRed ? "Ember Red" : "Graphite Silver" }
}

/// The symbols the notch uses.
enum DeckSymbols {
    static let chat = "brain"
    static let images = "paintbrush.pointed.fill"
}
