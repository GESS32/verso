import Foundation

/// The station's model for local agents: ChatProxy on 127.0.0.1 plus the key in `deck-chat.json`.
@MainActor final class ChatIntegration: DeckIntegration {
    let id = "chat"
    var installed: Bool { true }
    // the problem is asked by Settings, which has no deck to pass in
    private weak var deck: AppDelegate?

    var problem: String? {
        guard let proxy = deck?.chatProxy, proxy.failed else { return nil }
        return L("integration.chat.busy", Int(proxy.port))
    }

    func start(_ deck: AppDelegate) {
        self.deck = deck
        // start() is also called at launch, when the proxy may already listen
        guard !deck.chatProxy.ready else { return }
        // the proxy writes nothing itself: it says when it listens, and the integrations run again at once
        deck.chatProxy.whenReady { [weak deck] in
            MainActor.assumeIsolated {
                guard let deck, let state = deck.state else { return }
                deck.integrations.stationChanged(deck, state)
            }
        }
        deck.chatProxy.start()
    }

    /// The port may have been taken only for a while, such as by a Deck that was quitting: tried again at every refresh.
    func stationChanged(_ deck: AppDelegate, _ state: PCState) {
        if deck.chatProxy.failed { deck.chatProxy.start() }
    }

    func stop(_ deck: AppDelegate) {
        deck.chatProxy.whenReady(nil)
        deck.chatProxy.stop()
        self.deck = nil
    }
}
