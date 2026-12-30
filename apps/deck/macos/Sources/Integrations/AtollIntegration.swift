import Foundation

/// Atoll, the Mac's notch: a tab with the buttons and a live activity of the station (`AtollBridge.swift`).
/// Off by default like every integration (docs/deck.md).
@MainActor final class AtollIntegration: DeckIntegration, DeckSurface {
    let id = "atoll"
    let bridge = AtollBridge()
    var installed: Bool { bridge.installed }
    var problem: String? { bridge.problem }

    /// It already shows the state and has its own way back to the menu, so the icon may hide.
    var showsState: Bool { bridge.healthy }
    /// Atoll runs: the tab is about to show, even while it is being authorized.
    var mayShowSoon: Bool { bridge.running }

    /// The tab's page, kept so a later `start` gets it too.
    private var page: String?

    func start(_ deck: AppDelegate) {
        bridge.onProblemChange = { [weak deck] in
            deck?.rebuild()
            deck?.updateIconVisibility()
            deck?.integrations.problemChanged()
        }
        bridge.panelHTML = page
        bridge.enabled = true
        bridge.sync(deck.snapshot)
        deck.updateIconVisibility()
    }

    func stop(_ deck: AppDelegate) {
        bridge.enabled = false
        // Goes after any apply in flight; a disabled bridge takes the tab and the activity down.
        bridge.sync(deck.snapshot)
        deck.updateIconVisibility()
    }

    func sync(_ snapshot: DeckSnapshot) { bridge.sync(snapshot) }
    func hold(_ on: Bool) -> Bool { bridge.holdNotchOpen(on) }
    func pageChanged(_ html: String) { page = html; bridge.panelHTML = html }
    func shutdown(_ done: @escaping () -> Void) { bridge.shutdown(then: done) }
}
