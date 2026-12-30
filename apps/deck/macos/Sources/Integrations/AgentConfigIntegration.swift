import Foundation

/// One agent's config (`apps/deck/macos/Resources/agent-config.py`): the station's provider and the `verso` MCP server, refreshed when the
/// preset changes and taken back when switched off.
@MainActor final class AgentConfigIntegration: DeckIntegration {
    let id: String
    private let home: String
    private var syncedPreset: String?
    /// The preset that was not written, and when to try again: the station's events come every few seconds, while a
    /// config with comments stays as it is until the user changes it.
    private var failed: (preset: String, retry: Date)?
    private var running = false
    /// Bumped by start, stop and profileChanged: a write that answers too late is dropped.
    private var epoch = 0
    /// A stop came in while a write ran: the removal follows it, so only one operation is ever on its way.
    private var removeAfterRun = false
    /// The choice of tools changed while no model runs, and is not in the config yet.
    private var toolsWaiting = false
    /// The config was written since start() for this station.
    private var written = false
    private var waiting = false
    private weak var lastDeck: AppDelegate?
    private(set) var problem: String?

    var note: String? { waiting ? L("integration.agent.waiting", Integrations.title(id)) : nil }

    var requires: [String] { ["chat"] }

    init(id: String, home: String) {
        self.id = id
        self.home = home
    }

    /// The agent is worth offering only where its config folder is.
    var installed: Bool {
        FileManager.default.fileExists(atPath: (home as NSString).expandingTildeInPath)
    }

    func start(_ deck: AppDelegate) {
        // a fresh start must write again, whatever was written before the app was quit
        epoch += 1
        removeAfterRun = false
        syncedPreset = nil
        failed = nil
        written = false
        lastDeck = deck
        if let state = deck.state { stationChanged(deck, state) } else { setWaiting(true, deck) }
    }

    /// Another choice of tools in Settings. A tool the user took away must be gone at once, so without a running
    /// model, whose name and size the whole config needs, only the address of the tools is replaced.
    func toolsChanged(_ deck: AppDelegate) {
        epoch += 1
        syncedPreset = nil
        failed = nil
        lastDeck = deck
        if let state = deck.state, state.chatRunning { stationChanged(deck, state); return }
        toolsWaiting = true
        writeTools(deck)
    }

    private func writeTools(_ deck: AppDelegate) {
        guard toolsWaiting, !running, let script = Self.scriptURL else { return }
        toolsWaiting = false
        running = true
        let proxy = deck.chatProxy
        run(["-I", script.path, "--tools-only", "--mcp", proxy.mcpURL, "--only-existing", id], key: proxy.key) { [weak self, weak deck] status, output in
            guard let self else { return }
            let deck = deck ?? self.lastDeck
            self.running = false
            NSLog("Verso: tools of \(self.id): \(output.trimmingCharacters(in: .whitespacesAndNewlines))")
            self.setProblem(self.failure(status), deck)
            if let deck { self.afterRun(deck, changed: true) }
        }
    }

    func stationChanged(_ deck: AppDelegate, _ state: PCState) {
        setWaiting(!state.chatRunning && !written, deck)
        // an engine without presets may come back with another model: written again after each start
        guard state.chatRunning else { if syncedPreset == "" { syncedPreset = nil }; return }
        let preset = state.preset ?? ""
        if let failed, failed.preset == preset, Date() < failed.retry { return }
        guard preset != syncedPreset, !running, let script = Self.scriptURL else { return }
        // ChatIntegration calls stationChanged again as soon as the proxy listens
        guard deck.chatProxy.ready else { return }
        running = true
        lastDeck = deck
        let at = epoch
        let proxy = deck.chatProxy
        run(["-I", script.path, "--url", proxy.url, "--mcp", proxy.mcpURL, "--only-existing", id], key: proxy.key) { [weak self, weak deck] status, output in
            guard let self else { return }
            let deck = deck ?? self.lastDeck
            self.running = false
            NSLog("Verso: \(self.id) for \(preset): \(output.trimmingCharacters(in: .whitespacesAndNewlines))")
            // started, stopped or re-paired while this ran: its answer is out of date
            if self.epoch == at {
                self.setProblem(self.failure(status), deck)
                if status == 0 { self.syncedPreset = preset; self.written = true }
                self.failed = status == 0 ? nil : (preset, Date().addingTimeInterval(status == 3 ? 55 : 10))
            }
            if let deck { self.afterRun(deck, changed: self.epoch != at || (deck.state?.preset ?? "") != preset) }
        }
    }

    /// Another station means another url and key, so the next refresh must write again.
    func profileChanged(_ deck: AppDelegate) {
        epoch += 1
        syncedPreset = nil
        failed = nil
        written = false
    }

    func stop(_ deck: AppDelegate) {
        epoch += 1
        syncedPreset = nil
        toolsWaiting = false
        lastDeck = deck
        setProblem(nil, deck)
        setWaiting(false, deck)
        guard Self.scriptURL != nil else { return }
        // a write still on its way would put the provider back after the removal: queue it behind it
        if running { removeAfterRun = true; return }
        remove(deck)
    }

    /// Runs when a write or a removal is over: a queued stop removes now, otherwise a state that arrived while
    /// running is written now, but only if `changed` says something did (the `syncedPreset` guard stops repeats).
    private func afterRun(_ deck: AppDelegate, changed: Bool) {
        if removeAfterRun {
            removeAfterRun = false
            remove(deck)
        } else if changed, deck.integrations.isOn(id) {
            if let state = deck.state { stationChanged(deck, state) }
            writeTools(deck)
        }
    }

    private func remove(_ deck: AppDelegate) {
        guard let script = Self.scriptURL else { return }
        running = true
        lastDeck = deck
        run(["-I", script.path, "--remove", "--only-existing", id]) { [weak self, weak deck] status, output in
            guard let self else { return }
            let deck = deck ?? self.lastDeck
            self.running = false
            NSLog("Verso: \(self.id) removed: \(output.trimmingCharacters(in: .whitespacesAndNewlines))")
            self.setProblem(self.failure(status), deck)
            if let deck { self.afterRun(deck, changed: true) }
        }
    }

    /// What to tell about the script's exit code; 3 — a config that is not plain JSON, which it leaves alone.
    private func failure(_ status: Int32) -> String? {
        switch status {
        case 0: nil
        case 3: L("integration.agent.unreadable", home)
        case Self.noPython: L("integration.agent.noPython")
        default: L("integration.agent.failed")
        }
    }

    /// Settings reads the problem without a deck in hand, so a changed value is announced.
    private func setProblem(_ text: String?, _ deck: AppDelegate?) {
        guard problem != text else { return }
        problem = text
        deck?.integrations.problemChanged()
    }

    private func setWaiting(_ on: Bool, _ deck: AppDelegate?) {
        guard waiting != on else { return }
        waiting = on
        deck?.integrations.problemChanged()
    }

    private static var scriptURL: URL? {
        Bundle.main.path(forResource: "agent-config", ofType: "py").map { URL(fileURLWithPath: $0) }
    }

    private nonisolated static let noPython: Int32 = -2

    /// macOS has only a stub of python3 until the Command Line Tools are installed: it opens a window that offers them,
    /// and would do so at every try.
    private nonisolated static func pythonReady() -> Bool {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/xcode-select")
        p.arguments = ["-p"]
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        guard (try? p.run()) != nil else { return false }
        p.waitUntilExit()
        return p.terminationStatus == 0
    }

    /// The script writes other programs' configs and may take a moment; off the main actor, answer on it.
    /// The key goes in the environment: arguments are seen by every user of this Mac.
    private func run(_ args: [String], key: String? = nil, _ done: @escaping @MainActor (Int32, String) -> Void) {
        Task.detached {
            guard Self.pythonReady() else { return await done(Self.noPython, "no Command Line Tools, so no python3") }
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
            p.arguments = args
            if let key { p.environment = ProcessInfo.processInfo.environment.merging(["VERSO_DECK_KEY": key]) { $1 } }
            // one pipe for both streams: reading two pipes in turn can block once the second fills up
            let pipe = Pipe()
            p.standardOutput = pipe
            p.standardError = pipe
            do {
                try p.run()
                let data = pipe.fileHandleForReading.readDataToEndOfFile()
                p.waitUntilExit()
                await done(p.terminationStatus, String(decoding: data, as: UTF8.self))
            } catch {
                await done(-1, error.localizedDescription)
            }
        }
    }
}
