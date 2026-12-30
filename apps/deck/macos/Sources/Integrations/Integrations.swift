import Foundation

/// A link between Verso Deck and another program on this Mac (docs/deck.md). Off by default.
@MainActor protocol DeckIntegration: AnyObject {
    var id: String { get }
    /// Integrations it needs switched on (agents need "chat").
    var requires: [String] { get }
    /// The program is on this Mac: only then it is offered in Settings.
    var installed: Bool { get }
    /// What went wrong, shown under its switch; nil — fine.
    var problem: String? { get }
    /// What it waits for before it works, shown under its switch: nothing is wrong, nothing is to be done now.
    var note: String? { get }
    /// Switched on, or the app started with it on.
    func start(_ deck: AppDelegate)
    /// Switched off: take back what it wrote into other programs' configs.
    func stop(_ deck: AppDelegate)
    /// The station's state was refreshed: a new preset, another engine.
    func stationChanged(_ deck: AppDelegate, _ state: PCState)
    /// Another station was paired or chosen.
    func profileChanged(_ deck: AppDelegate)
    /// Another integration was switched on or off.
    func integrationsChanged(_ deck: AppDelegate)
}

extension DeckIntegration {
    var requires: [String] { [] }
    var problem: String? { nil }
    var note: String? { nil }
    func stationChanged(_ deck: AppDelegate, _ state: PCState) {}
    func profileChanged(_ deck: AppDelegate) {}
    func integrationsChanged(_ deck: AppDelegate) {}
}

/// An integration that shows the station's state outside the menu bar, such as Atoll's notch tab. The core asks
/// surfaces, never a program by name, whether the menu bar icon may hide and notifications are doubled.
@MainActor protocol DeckSurface: AnyObject {
    /// It shows the state with a way back to the menu (the "⋯" button).
    var showsState: Bool { get }
    /// Its program runs: it is about to show (the first seconds after launch).
    var mayShowSoon: Bool { get }
    func sync(_ snapshot: DeckSnapshot)
    /// Keep it open while the menu pops over it; returns whether a hold was sent (the release must follow).
    func hold(_ on: Bool) -> Bool
    /// The page of its tab changed: the local server's port, the palette.
    func pageChanged(_ html: String)
    /// Take everything down before the app quits.
    func shutdown(_ done: @escaping () -> Void)
}

/// The list from the core: which integrations exist and how their switches behave. Everything else lives in
/// `apps/deck/macos/Sources/Integrations/<name>`.
@MainActor final class Integrations {
    let all: [DeckIntegration]
    private let defaults: UserDefaults
    /// After any switch, so Settings can redraw itself.
    var onChange: (() -> Void)?

    /// Posted after a switch or when an integration's problem or note changes: Settings redraw on it.
    static let changedNotification = Notification.Name("VersoDeckIntegrationsChanged")

    func problemChanged() { NotificationCenter.default.post(name: Self.changedNotification, object: self) }

    /// The surfaces that are on: the state goes to them, and they say whether the menu bar icon may hide.
    var surfaces: [DeckSurface] { all.compactMap { isOn($0.id) ? $0 as? DeckSurface : nil } }

    func sync(_ snapshot: DeckSnapshot) { for s in surfaces { s.sync(snapshot) } }

    /// Asked on every surface, so the release goes out even if the answer came from another one.
    func hold(_ on: Bool) -> Bool {
        var sent = false
        for s in surfaces where s.hold(on) { sent = true }
        return sent
    }

    /// Every integration that is a surface, on or off: one switched on later already has the page.
    func pageChanged(_ html: String) { for i in all { (i as? DeckSurface)?.pageChanged(html) } }

    /// Shut the surfaces down one after another, then `done()` (at once when there are none).
    func shutdown(_ done: @escaping () -> Void) {
        let rest = surfaces
        func next(_ i: Int) {
            guard i < rest.count else { done(); return }
            rest[i].shutdown { next(i + 1) }
        }
        next(0)
    }

    init(_ all: [DeckIntegration], defaults: UserDefaults = .standard) {
        self.all = all
        self.defaults = defaults
    }

    /// The only place listing concrete integrations; requirements first.
    static func standard() -> Integrations {
        Integrations([ChatIntegration(),
                      AgentConfigIntegration(id: "pi", home: "~/.pi/agent"),
                      AgentConfigIntegration(id: "opencode", home: "~/.config/opencode"),
                      AtollIntegration(),
                      OpenIDEAIntegration()])
    }

    func isOn(_ id: String) -> Bool { defaults.bool(forKey: "integration.\(id)") }

    static func title(_ id: String) -> String { L("integration.\(id)") }
    static func about(_ id: String) -> String { L("integration.\(id).about") }

    func startAll(_ deck: AppDelegate) {
        for i in all where isOn(i.id) { i.start(deck) }
    }

    /// Switching on also switches on what it requires; switching off also switches off what needs this one, so a
    /// half-running setup (agents without chat) never happens.
    func set(_ id: String, on: Bool, _ deck: AppDelegate) {
        guard isOn(id) != on else { return }
        if on { turnOn(id, deck) } else { turnOff(id, deck) }
        // Everyone still on is told, except the one that was just switched: it has just seen its own change.
        for i in all where i.id != id && isOn(i.id) { i.integrationsChanged(deck) }
        onChange?()
        problemChanged()
    }

    func stationChanged(_ deck: AppDelegate, _ state: PCState) {
        for i in all where isOn(i.id) { i.stationChanged(deck, state) }
    }

    func profileChanged(_ deck: AppDelegate) {
        for i in all where isOn(i.id) { i.profileChanged(deck) }
    }

    /// The tools the agents get were changed in Settings: their configs hold the MCP url built from that choice.
    func agentToolsChanged(_ deck: AppDelegate) {
        for i in all where isOn(i.id) { (i as? AgentConfigIntegration)?.toolsChanged(deck) }
    }

    private func byId(_ id: String) -> DeckIntegration? { all.first { $0.id == id } }

    private func turnOn(_ id: String, _ deck: AppDelegate) {
        guard let i = byId(id), !isOn(id) else { return }
        for r in i.requires { turnOn(r, deck) }
        defaults.set(true, forKey: "integration.\(id)")
        i.start(deck)
    }

    private func turnOff(_ id: String, _ deck: AppDelegate) {
        guard let i = byId(id), isOn(id) else { return }
        for r in all where r.requires.contains(id) { turnOff(r.id, deck) }
        defaults.set(false, forKey: "integration.\(id)")
        i.stop(deck)
    }
}
