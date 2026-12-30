import AppKit
import ScreenCaptureKit

/// Pictures of the Verso Deck menu and its windows for a review (apps/deck/macos/dev/deck-menu-shots.sh runs this, see its header).
/// Everything shown is the app's own code (apps/deck/macos/Sources/) in states it really gets: from the mock station — its
/// scenarios, its `/_mock` routes — or set on the AppDelegate the way the app sets it. The menus open on the screen
/// and only this process's own windows are pictured, which macOS allows without the permission to record the screen.
/// Run inside a copy of the bundle with an identifier of its own, never as the app (deck-menu-shots.sh).
@main
@MainActor
enum Shots {
    static let scale: CGFloat = 2

    static var out: URL!, clip: URL!
    static var lang = "en", mode = "all"
    static var dark = false
    static var endAt = Date()
    static var deck: AppDelegate!
    static var screen = NSRect.zero   // the main screen, the menus open in its corner
    static var missing: [String] = []
    static var desk: NSWindow!   // a plain desktop: menus and dialogs let what is behind them through

    static func main() {
        let app = ActiveApplication.shared   // the shared application of this class, see below
        app.setActivationPolicy(.accessory)
        let args = CommandLine.arguments
        guard args.count >= 7 else { print("usage: Verso OUT_DIR LANG all|outcomes|job DARK SECONDS CLIP"); exit(2) }
        // the picture of a Deck without a station deletes the config: only ever that of the copy
        guard VersoProfile.configURL.path.hasPrefix(FileManager.default.temporaryDirectory.path) else {
            print("VERSO_CONFIG has to point into the temporary folder of deck-menu-shots.sh"); exit(2)
        }
        out = URL(fileURLWithPath: args[1]); lang = args[2]; mode = args[3]
        dark = args[4] == "1"
        endAt = Date().addingTimeInterval(Double(args[5]) ?? 21)
        clip = URL(fileURLWithPath: args[6])
        try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        app.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)   // whatever this Mac is set to
        screen = NSScreen.main?.frame ?? NSRect(x: 0, y: 0, width: 1600, height: 1000)

        // The Deck of this machine, with the status item taken back: it never becomes the app it was built as. No
        // menu delegate on purpose: a refresh when the menu opens would drop the update line set here by hand.
        deck = AppDelegate()
        NSStatusBar.system.removeStatusItem(deck.item)
        deck.menu.autoenablesItems = false
        let d = UserDefaults.standard
        d.set(false, forKey: "checkUpdates")   // no trip to GitHub; the lines come from the mock and by hand
        let limit = Timer(timeInterval: 1, repeats: true) { _ in
            if Date() > endAt.addingTimeInterval(-1) { print("the time limit is reached"); finish() }
        }
        RunLoop.main.add(limit, forMode: .common)
        desk = NSWindow(contentRect: screen, styleMask: .borderless, backing: .buffered, defer: false)
        desk.backgroundColor = NSColor(white: dark ? 0.2 : 0.8, alpha: 1)
        desk.orderFrontRegardless()
        app.activate(ignoringOtherApps: true)
        deck.refresh(); deck.refreshStats()
        Task { await run() }
        app.run()
    }

    static func run() async {
        let by = Date().addingTimeInterval(20)
        while Date() < by {
            if !deck.catalog.isEmpty && deck.state?.reachable == true { break }
            await wait(0.1)
        }
        guard !deck.catalog.isEmpty, deck.state?.reachable == true else {
            print("the station of the copy does not answer"); finish()
        }
        do {
            if mode == "job" { try await jobMenu(); await formAndPairing() }
            else if mode == "outcomes" { try await outcomes() } else { try await everything() }
        } catch { print("stopped: \(error)") }
        finish()
    }

    static func finish() -> Never {
        for m in missing { print("not captured: \(m)") }
        exit(0)
    }

    // MARK: the states

    /// The menu with the model running and a task at 40 %: the mock's frozen `busy` state, and its run tracked the
    /// way the app tracks a run it started (AppDelegate.track).
    static func jobMenu() async throws {
        try await reset("busy")
        guard await until(10, { deck.state?.queueRunning == true && deck.state?.chatRunning == true }) else {
            throw Fail(text: "the busy state did not arrive")
        }
        let (run, _) = try await runOf("run_demo_active_1")
        deck.track(run, client: deck.client!)
        await menuShot("menu-job-\(lang)-\(dark ? "dark" : "light")", deck.menu)
    }

    /// The form of a tool with its file, and the pairing dialog.
    static func formAndPairing() async {
        let look = "\(lang)-\(dark ? "dark" : "light")"
        deck.rebuild()
        if let tool = deck.catalog.first(where: { $0.tool_id == "verso/extract-audio" }) {
            await dialogShot("form-tool-\(look)", close: L("draw.cancel"), file: true) {
                _ = deckForm(title: tool.title, summary: tool.summary, schema: tool.schema)
            }
        } else {
            missing.append("form-tool: the station has no extract-audio tool")
        }
        deck.pairStation()
        await windowShot("pair-station-\(look)") { deck.pairWindow }
    }

    /// The recent runs of the mock, tracked the way the app tracks those it started.
    static func recentRuns() async {
        for id in ["run_demo_audio", "run_demo_words", "run_demo_failed", "run_demo_cancelled", "run_demo_interrupted"] {
            guard let (run, _) = try? await runOf(id) else { continue }
            deck.track(run, client: deck.client!)
        }
    }

    static func everything() async throws {
        try await jobMenu()

        // a task waiting for the consent to switch engines: a pipeline with a drawing step, started while the chat
        // model holds the GPU — the server puts the step into the queue with that wait reason itself
        try await reset("default")
        _ = try await deck.client!.request("/pipelines", method: "POST", json: [
            "name": "Draw a picture", "steps": [["id": "picture", "tool_id": "mock/draw", "input": [String: Any]()]]])
        var asked = false
        let by = Date().addingTimeInterval(20)
        while Date() < by, !asked {
            deck.refresh(); await settled()
            asked = deck.pipelines.contains { $0.needsConsent }
            if !asked { await wait(0.5) }
        }
        guard asked else { throw Fail(text: "the pipeline did not wait for consent") }
        deck.currentRun = nil   // this picture is about the consent, not about the task above
        deck.lastError = ("The engine could not load the model: out of memory, it needs 23.1 GB and 14.2 GB are free", Date())
        deck.changed()
        await menuShot("menu-consent-\(lang)-light", deck.menu)
        deck.lastError = nil

        // the station free: the waiting pipeline and the model are gone, nothing runs
        try await reset("default")
        _ = try await deck.client!.request("/station/engines/chat/stop", method: "POST", json: ["confirm": true])
        deck.refresh(); await settled()
        guard await until(8, { deck.state?.chatRunning == false && deck.pipelines.isEmpty }) else {
            throw Fail(text: "the station did not come free")
        }
        await menuShot("menu-free-\(lang)-light", deck.menu)

        await recentRuns()
        await submenuShot("submenu-tools-\(lang)-light", "deck.tools")
        await submenuShot("submenu-recent-\(lang)-light", "deck.results")
        await submenuShot("submenu-station-\(lang)-light", "menu.station")   // the station's controls fold into it

        // the windows: the app's own dialogs, moved out of sight before they are drawn and closed with their own button
        await formAndPairing()
    }

    /// What comes of a run, the questions, and the station out of reach. Last, for it breaks the mock and the config.
    static func outcomes() async throws {
        try await reset("default")
        for (name, id) in [("run-result", "run_demo_audio"), ("run-error", "run_demo_failed")] {
            deck.showResult(id, deck.client!)
            await windowShot("\(name)-\(lang)-light") { deck.resultWindow }
        }
        // the question as the menu asks it about a pipeline that waits (DeckTools.addPipelines)
        await dialogShot("engine-switch-\(lang)-light", close: L("draw.cancel")) {
            _ = deck.askStation("", title: L("deck.switch", "Draw a picture"), ok: L("confirm.startOK"))
        }

        // both new versions: the station's from the mock's `--update-available`, Deck's set the way checkDeckUpdate sets it
        deck.refresh(); await settled()
        if let stationUpdate = deck.stationUpdate {
            _ = stationUpdate
            deck.deckUpdate = NewVersion(version: "9.9.9", url: "https://github.com/GESS32/verso/releases/tag/deck-v9.9.9")
            deck.changed()
            await menuShot("menu-updates-\(lang)-light", deck.menu)
        } else {
            missing.append("menu-updates: the station reports no new version")
        }

        // unreachable: the mock cuts the connection to /station without answering
        await settled()   // the refresh of the menu just closed
        try await control("POST", "/_mock/faults", ["route": "GET /api/v1/station", "times": 1000, "drop": "before"])
        deck.refresh(); await settled()
        guard await until(8, { deck.state?.configured == true && deck.state?.station == nil }) else {
            throw Fail(text: "the station did not go unreachable")
        }
        await menuShot("menu-unreachable-\(lang)-light", deck.menu)
        try? await control("DELETE", "/_mock/faults")

        // not connected: the copy's own config file is gone, as before the first pairing
        try FileManager.default.removeItem(at: VersoProfile.configURL)
        deck.refresh(); await settled(15)
        guard await until(8, { deck.state?.configured == false }) else { throw Fail(text: "the unpaired state did not arrive") }
        await menuShot("menu-unpaired-\(lang)-light", deck.menu)
    }

    // MARK: the menu pictures

    static func menuShot(_ name: String, _ menu: NSMenu) async {
        let corner = NSPoint(x: screen.minX + 80, y: screen.maxY - 26)
        // tracking holds the run loop until the menu closes, so it starts from there and not from this task (film.swift)
        RunLoop.main.perform(inModes: [.common]) { _ = MainActor.assumeIsolated { menu.popUp(positioning: nil, at: corner, in: nil) } }
        CFRunLoopWakeUp(CFRunLoopGetMain())
        var window: NSWindow?
        for _ in 0..<80 {
            window = NSApp.windows.first { $0.isVisible && String(describing: type(of: $0)).contains("PopupMenu") }
            if window != nil { break }
            await wait(0.05)
        }
        guard let window else { missing.append("\(name): the menu did not open"); menu.cancelTracking(); return }
        await wait(0.5)
        await save(name, window: window)
        menu.cancelTracking()
        await wait(0.3)
    }

    /// A submenu on its own, detached from its row as showDeckPresets does; put back afterwards.
    static func submenuShot(_ name: String, _ key: String) async {
        deck.rebuild()
        guard let item = deck.menu.items.first(where: { $0.submenu != nil && $0.title == L(key) }), let sub = item.submenu else {
            missing.append("\(name): the menu has no \(key) submenu"); return
        }
        item.submenu = nil
        await menuShot(name, sub)
        item.submenu = sub
    }

    /// What is inside this frame, of this process's windows alone, at 2x. Not on the main actor: see dialogShot.
    static func save(_ name: String, window: NSWindow) async {
        if let problem = await picture(name, window.frame, screen, out) { missing.append("\(name): \(problem)") }
    }

    nonisolated static func picture(_ name: String, _ frame: NSRect, _ screen: NSRect, _ out: URL) async -> String? {
        do {
            let content = try await SCShareableContent.currentProcess
            let mine = content.applications.filter { $0.processID == ProcessInfo.processInfo.processIdentifier }
            let setup = SCStreamConfiguration()
            setup.width = Int(frame.width * 2)
            setup.height = Int(frame.height * 2)
            setup.showsCursor = false
            // all windows of the app, cut to this one: macOS draws a menu or a dialog in a glass window beside it, and
            // the window itself is empty
            setup.sourceRect = CGRect(x: frame.minX - screen.minX, y: screen.maxY - frame.maxY, width: frame.width, height: frame.height)
            let image = try await SCScreenshotManager.captureImage(
                contentFilter: SCContentFilter(display: content.displays[0], including: mine, exceptingWindows: []), configuration: setup)
            guard let data = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:]) else { return "no PNG of it" }
            try data.write(to: out.appendingPathComponent(name + ".png"))
            print("\(name): \(image.width)x\(image.height)")
            return nil
        } catch { return "\(error)" }
    }

    /// A window that is no dialog: it is waited for and closed from here.
    static func windowShot(_ name: String, _ window: () -> NSWindow?) async {
        guard await until(5, { window()?.isVisible == true }), let window = window() else {
            missing.append("\(name): the window did not open"); return
        }
        await wait(1)   // its text comes from a file
        await save(name, window: window)
        window.close()
    }

    // MARK: the dialog pictures

    /// Opens one of the app's dialogs, pictures it and closes it with its own button. A dialog the app opens from a
    /// task holds the main actor until it closes, so a timer does all of it and nothing here waits meanwhile.
    static func dialogShot(_ name: String, close: String, file: Bool = false, _ open: @escaping () -> Void) async {
        var over = false, seen: Date?, shot: Task<String?, Never>?
        let answer = Answer(), by = Date().addingTimeInterval(5)
        let timer = Timer(timeInterval: 0.05, repeats: true) { timer in
            MainActor.assumeIsolated {
                guard let window = NSApp.modalWindow, window.isVisible, let content = window.contentView else {
                    if seen == nil, Date() > by { missing.append("\(name): the dialog did not open"); timer.invalidate(); over = true }
                    return
                }
                if seen == nil {
                    seen = Date()
                    // the file without the system's panel, which would show this Mac's folders
                    if file, let button = findView(FileButton.self, in: content) { button.urls = [clip] }
                }
                if shot == nil, Date().timeIntervalSince(seen!) > 0.4 {
                    let (frame, screen, out) = (window.frame, screen, out!)
                    shot = Task.detached { let p = await picture(name, frame, screen, out); answer.give(p); return p }
                }
                guard let given = answer.given else { return }
                if let problem = given.problem { missing.append("\(name): \(problem)") }
                timer.invalidate()
                over = true
                guard let button = findButton(in: content, titled: close) else { print("stopped: \(name) has no button \(close)"); finish() }
                button.performClick(nil)
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        RunLoop.main.perform(inModes: [.common]) { MainActor.assumeIsolated { open() } }
        CFRunLoopWakeUp(CFRunLoopGetMain())
        _ = await until(12) { over && NSApp.modalWindow == nil }
        await wait(0.2)
    }

    /// The answer of a picture, read by the timer.
    final class Answer: @unchecked Sendable {
        private let lock = NSLock()
        private var value: (problem: String?, Void)?
        func give(_ problem: String?) { lock.withLock { value = (problem, ()) } }
        var given: (problem: String?, Void)? { lock.withLock { value } }
    }

    // MARK: the mock

    /// A `/_mock` route: no token, and not under /api/v1.
    static func control(_ method: String, _ path: String, _ body: [String: Any]? = nil) async throws {
        guard let base = deck.profile?.urls.first else { throw Fail(text: "no station in VERSO_CONFIG") }
        var r = URLRequest(url: URL(string: base + path)!)
        r.httpMethod = method
        r.timeoutInterval = 10
        if let body {
            r.httpBody = try JSONSerialization.data(withJSONObject: body)
            r.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        _ = try await URLSession.shared.data(for: r)
    }

    static func reset(_ scenario: String) async throws {
        try await control("POST", "/_mock/reset", ["scenario": scenario])
        deck.refresh()
        await settled()
    }

    /// A run of the mock with the tool it ran, for the title the menu shows.
    static func runOf(_ id: String) async throws -> (VersoRun, String) {
        guard let client = deck.client else { throw Fail(text: "no station") }
        let data = try await client.request("/runs/" + id)
        let tool = ((try? JSONSerialization.jsonObject(with: data)) as? [String: Any])?["tool_id"] as? String ?? id
        return (try JSONDecoder().decode(VersoRun.self, from: data), tool)
    }

    // MARK: small helpers

    static func wait(_ seconds: Double) async {
        await withCheckedContinuation { done in
            RunLoop.main.add(Timer(timeInterval: seconds, repeats: false) { _ in done.resume() }, forMode: .common)
        }
    }

    static func until(_ seconds: TimeInterval, _ check: () -> Bool) async -> Bool {
        let by = Date().addingTimeInterval(seconds)
        while Date() < by {
            if check() { return true }
            await wait(0.05)
        }
        return false
    }

    /// A refresh on its way is over.
    static func settled(_ seconds: TimeInterval = 8) async {
        let by = Date().addingTimeInterval(seconds)
        while deck.refreshing, Date() < by { await wait(0.1) }
    }

    static func findView<V: NSView>(_ type: V.Type, in view: NSView) -> V? {
        if let found = view as? V { return found }
        for child in view.subviews { if let found = findView(type, in: child) { return found } }
        return nil
    }

    static func findButton(in view: NSView, titled title: String) -> NSButton? {
        if let button = view as? NSButton, button.title == title { return button }
        for child in view.subviews { if let found = findButton(in: child, titled: title) { return found } }
        return nil
    }
}

struct Fail: Error { let text: String }
extension Fail: CustomStringConvertible { var description: String { text } }

/// The copy is run from a shell and can never be the frontmost app, and in an inactive app every control is grey in
/// both positions. This says the app is active, so the pictures show the colors a user sees (deck-shots.swift).
final class ActiveApplication: NSApplication {
    override var isActive: Bool { true }
}
