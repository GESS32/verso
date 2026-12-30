import Foundation

// What Deck sends to Atoll over its JSON-RPC (AtollRPC.swift), and only that: a live activity on the closed notch and a
// tab of the open one. Atoll decodes these messages with Swift's synthesized Codable, so the names of the properties,
// cases and labels below are the protocol; dev/deck-check.swift compares the JSON with what Atoll is known to accept.

struct NotchColor: Encodable, Equatable {
    var red, green, blue: Double
    var alpha = 1.0

    static let black = NotchColor(red: 0, green: 0, blue: 0)
}

struct NotchFont: Encodable, Equatable {
    var size: Double
    var weight = "regular"
    var design = "default"
    var isMonospacedDigit = false
}

enum NotchIcon: Encodable, Equatable {
    case symbol(name: String, size: Double, weight: String)
    case image(data: Data, size: CGSize, cornerRadius: Double)
}

/// The live activity of the closed notch.
struct NotchActivity: Encodable, Equatable {
    enum Trailing: Encodable, Equatable { case none }
    enum Indicator: Encodable, Equatable {
        case ring(diameter: Double, strokeWidth: Double, color: NotchColor)
    }
    /// The text Atoll slides out under the notch on a change: Deck does not use it.
    struct SneakPeek: Encodable, Equatable {
        var enabled = false
        var showOnUpdate = false
    }

    let id: String
    var bundleIdentifier = Bundle.main.bundleIdentifier ?? ""
    var priority = "normal"
    var title: String
    var leadingIcon: NotchIcon
    var trailingContent = Trailing.none
    var progressIndicator: Indicator?
    var progress: Double
    var accentColor: NotchColor
    var allowsMusicCoexistence = true
    var centerTextStyle = "inheritUser"
    var sneakPeekConfig = SneakPeek()
    var metadata: [String: String] = [:]
}

/// A tab of the open notch: a web page, or sections drawn by Atoll.
struct NotchTab: Encodable, Equatable {
    struct Page: Encodable, Equatable {
        var title = "Verso"
        var iconSymbolName = "cpu"
        var preferredHeight: Double?
        var sections: [Section] = []
        var webContent: Web?
        var allowWebInteraction = false
        var contentLayout: String?
    }
    struct Web: Encodable, Equatable {
        var html: String
        var preferredHeight: Double
        var isTransparent = false
        var allowLocalhostRequests = true
        var allowRemoteRequests = false
        var backgroundColor = NotchColor.black
    }
    struct Section: Encodable, Equatable {
        var title: String
        var subtitle: String?
        var layout = "stack"
        var elements: [Element]
    }
    enum Element: Encodable, Equatable {
        case text(String, alignment: String = "leading", font: NotchFont, color: NotchColor? = nil)
        case progress(Bar, value: Double, color: NotchColor)
    }
    enum Bar: Encodable, Equatable {
        case bar(height: Double = 4, cornerRadius: Double = 2)
    }

    let id: String
    var bundleIdentifier = Bundle.main.bundleIdentifier ?? ""
    var priority = "normal"
    var accentColor: NotchColor
    var metadata: [String: String] = [:]
    var tab: Page
}
