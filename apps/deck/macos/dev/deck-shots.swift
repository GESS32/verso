import AppKit

/// Pictures of the Deck settings window for a design review (apps/deck/macos/dev/deck-shots.sh runs this, see its header).
/// The window comes from the app itself (`AppDelegate.showSettings`), only its place and appearance are set here:
/// it is ordered in far outside the screen and drawn into a bitmap, so nothing shows and no permission is asked for.
/// Run from inside a copy of the bundle with an identifier of its own, never as the app (deck-shots.sh).
@main
enum Shots {
    static let scale: CGFloat = 2
    /// The window is drawn here: far outside every screen, so a frame that slips through stays out of sight.
    static let offscreen = NSPoint(x: -20000, y: -20000)

    static func main() throws {
        let app = ActiveApplication.shared   // the shared application of this class, see ActiveApplication below
        app.setActivationPolicy(.accessory)   // no Dock tile, no menu of its own, and it takes no focus
        let out = URL(fileURLWithPath: CommandLine.arguments[1])
        try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

        // The Deck of this machine, with the status item taken back: it never becomes the app it was built as.
        let deck = AppDelegate()
        NSStatusBar.system.removeStatusItem(deck.item)

        // the station of the copy (deck-shots.sh writes the profile): the tools of the window are the station's own
        guard let profile = VersoProfile.load() else { throw Fail(text: "no station in VERSO_CONFIG") }
        deck.profile = profile
        deck.client = VersoClient(profile)

        // One pane per part the window grows beyond its base: the station's tools for the agents (an agent switched
        // on) and the menu bar icon (a surface installed here and on). Which sections exist at all is the Deck's own
        // decision from this machine, so a pane that cannot happen here is not invented.
        let defaults = UserDefaults.standard
        let saved = deck.integrations.all.map { ($0.id, defaults.bool(forKey: "integration.\($0.id)")) }
        let surfaces = deck.integrations.all.filter { $0.installed && $0 is DeckSurface }.map { $0.id }
        var panes = [("general", [String]()), ("tools", ["chat", "pi"])]   // pi switches chat on itself
        if !surfaces.isEmpty { panes.append(("menu-bar", surfaces)) }

        // The tools section is full only where the station answers: without one the picture shows its excuse instead.
        var answer = ""
        Task { @MainActor in
            do { _ = try await deck.client!.llm(); answer = "ok" } catch { answer = "\(error)" }
        }
        let by = Date().addingTimeInterval(30)
        while answer.isEmpty, Date() < by { spin(0.1) }
        guard answer == "ok" else { throw Fail(text: "the tools of the station do not answer: \(answer)") }

        defer { for (id, on) in saved { defaults.set(on, forKey: "integration.\(id)") } }
        for (pane, on) in panes {
            for (id, _) in saved { defaults.set(on.contains(id), forKey: "integration.\(id)") }
            for dark in [false, true] {
                let file = out.appendingPathComponent("settings-\(pane)-\(dark ? "dark" : "light").png")
                let rep = try picture(deck, pane: pane, dark: dark)
                try rep.representation(using: .png, properties: [:])!.write(to: file)
                print("\(pane) \(dark ? "dark" : "light"): \(Int(rep.size.width))×\(Int(rep.size.height))")
            }
        }
    }

    /// The settings window of `deck` in one appearance, as a 2x bitmap.
    @MainActor static func picture(_ deck: AppDelegate, pane: String, dark: Bool) throws -> NSBitmapImageRep {
        deck.showSettings()
        guard let opened = deck.settingsWindow, let content = opened.contentView else {
            throw Fail(text: "the settings window did not open")
        }
        let size = content.frame.size, title = opened.title, style = opened.styleMask
        opened.close()
        deck.settingsWindow = nil   // the next pane builds the window again, with what its state shows
        // The window of the app can never be key here (the copy is not the app), and in an inactive window every
        // switch is grey. The same content in a window that says it is key is what a user looks at.
        let window = ActiveWindow(contentRect: NSRect(origin: .zero, size: size), styleMask: style,
                                 backing: .buffered, defer: false)
        window.title = title
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        window.contentView = content
        // before the window is drawn for the first time: out of sight and out of mind
        window.alphaValue = 0
        window.setFrameOrigin(offscreen)
        window.orderFrontRegardless()
        spin(0.4)   // SwiftUI lays out and asks the station for its tools on the run loop
        window.alphaValue = 1
        window.displayIfNeeded()
        spin(0.3)
        guard let view = window.contentView else { throw Fail(text: "the window has no content") }
        // the window's own frame view draws the title bar over the content, so the picture has the whole window
        let frame = view.superview ?? view
        let area = frame.bounds
        let rep = bitmap(area.size)
        frame.cacheDisplay(in: area, to: rep)
        window.orderOut(nil)
        window.close()
        guard !blank(rep) else { throw Fail(text: "the picture of the \(pane) pane is empty") }
        return rep
    }

    /// One color over the whole picture: SwiftUI did not draw, the appearance or the size is wrong.
    static func blank(_ rep: NSBitmapImageRep) -> Bool {
        var seen = Set<String>()
        for x in stride(from: 1, to: rep.pixelsWide, by: max(1, rep.pixelsWide / 12)) {
            for y in stride(from: 1, to: rep.pixelsHigh, by: max(1, rep.pixelsHigh / 12)) {
                guard let c = rep.colorAt(x: x, y: y) else { return true }
                seen.insert("\(Int(c.redComponent * 20))-\(Int(c.greenComponent * 20))-\(Int(c.blueComponent * 20))")
            }
        }
        return seen.count < 3
    }

    static func bitmap(_ size: NSSize) -> NSBitmapImageRep {
        let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size.width * scale), pixelsHigh: Int(size.height * scale),
                                   bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                                   colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        rep.size = size
        return rep
    }

    static func spin(_ seconds: Double) {
        let end = Date().addingTimeInterval(seconds)
        while Date() < end { RunLoop.main.run(mode: .default, before: Date().addingTimeInterval(0.05)) }
    }
}

struct Fail: Error { let text: String }
extension Fail: CustomStringConvertible { var description: String { text } }

/// The copy is run from a shell and can never be the frontmost app, and in an inactive app every switch is grey in
/// both positions. These two say the app and its window are active, so the pictures show the colors a user sees;
/// `ActiveApplication.shared` below makes it the shared application.
final class ActiveApplication: NSApplication {
    override var isActive: Bool { true }
}

final class ActiveWindow: NSWindow {
    override var isKeyWindow: Bool { true }
    override var isMainWindow: Bool { true }
    override var canBecomeKey: Bool { true }
}
