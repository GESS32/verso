import AppKit

// MARK: - rows

/// One line of the submenu; a row without a symbol is an ordinary one.
struct DeckActivityRow: Equatable {
    var title: String
    var symbol: String?
    var header = false
}

private let activityProcesses = 6

/// Past Verso first, since nothing else shows it, then the busiest processes, then the last requests. A part the
/// station did not give (no journal, no driver) is left out.
func deckActivityRows(load: StationLoad?, requests: ChatRequests?, engines: [String: String]) -> [DeckActivityRow] {
    var rows: [DeckActivityRow] = []
    let title = { (id: String) in engines[id] ?? id }
    let gb = { (bytes: Double) in L("activity.gb", bytes / 1_073_741_824) }

    let direct = (load?.processes ?? []).compactMap { p in p.client_of.map { L("activity.direct", p.name, title($0)) } }
        + (load?.other_clients ?? []).map { L("activity.directFrom", $0.address, title($0.engine_id), $0.connections) }
    if !direct.isEmpty {
        rows.append(DeckActivityRow(title: L("activity.bypass"), header: true))
        rows += direct.map { DeckActivityRow(title: $0, symbol: "exclamationmark.triangle") }
    }
    if let load, !load.processes.isEmpty {
        rows.append(DeckActivityRow(title: L("activity.processes"), header: true))
        rows += load.processes.prefix(activityProcesses).map { p in
            let whose = p.engine_id.map(title) ?? (p.run_id == nil ? nil : L("activity.run"))
            let parts = [L("activity.cpu", p.cpu_percent), gb(p.memory_bytes), p.vram_bytes.map { L("activity.vram", gb($0)) }, whose]
            return DeckActivityRow(title: p.name + " — " + parts.compactMap { $0 }.joined(separator: " · "))
        }
    }
    if let requests {
        rows.append(DeckActivityRow(title: L("activity.requests"), header: true))
        if requests.requests.isEmpty { rows.append(DeckActivityRow(title: L("activity.noRequests"))) }
        rows += requests.requests.map { r in
            let tokens = r.prompt_tokens == nil && r.completion_tokens == nil ? nil
                : L("activity.tokens", r.prompt_tokens ?? 0, r.completion_tokens ?? 0)
            let parts = [activityTime(r.created_at), r.device_name ?? L("activity.station"), r.client, r.model, tokens,
                         L("activity.seconds", r.duration_ms / 1000)]
            let symbol = ["cancelled": "slash.circle", "error": "exclamationmark.circle"][r.outcome]
            return DeckActivityRow(title: parts.compactMap { $0 }.joined(separator: " · "), symbol: symbol)
        }
    }
    return rows
}

/// "14:03", with the day when it is not today; the server's own text when it is no time at all.
func activityTime(_ text: String, now: Date = Date()) -> String {
    let whole = text.replacingOccurrences(of: #"\.\d+"#, with: "", options: .regularExpression)
    guard let date = ISO8601DateFormatter().date(from: whole) else { return text }
    let today = Calendar.current.isDate(date, inSameDayAs: now)
    let style = Date.FormatStyle(locale: Locale(identifier: uiLanguage))
    return date.formatted(today ? style.hour().minute() : style.day().month(.abbreviated).hour().minute())
}

// MARK: - menu

/// Read when it is opened: the load costs the station a measurement, so it is not polled with the rest.
@MainActor
final class DeckActivityMenu: NSMenu, NSMenuDelegate {
    private let client: VersoClient
    private let engines: [String: String]
    private var reading = false

    init(client: VersoClient, station: Station) {
        self.client = client
        engines = Dictionary(station.engines.map { ($0.engine_id, $0.title) }) { a, _ in a }
        super.init(title: L("deck.activity"))
        autoenablesItems = false
        delegate = self
        show([DeckActivityRow(title: L("activity.loading"))])
    }

    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func menuWillOpen(_ menu: NSMenu) {
        guard !reading else { return }
        reading = true
        Task {
            async let load = try? client.load()
            async let requests = try? client.chatRequests(limit: 8)
            let rows = deckActivityRows(load: await load, requests: await requests, engines: engines)
            reading = false
            show(rows.isEmpty ? [DeckActivityRow(title: L("activity.unavailable"))] : rows)
        }
    }

    func show(_ rows: [DeckActivityRow]) {
        removeAllItems()
        for row in rows {
            if row.header, numberOfItems > 0 { addItem(.separator()) }
            let item = NSMenuItem(title: row.title, action: nil, keyEquivalent: "")
            item.isEnabled = false
            if let symbol = row.symbol { item.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil) }
            addItem(item)
        }
    }
}

extension AppDelegate {
    /// "What loads the station": only for a device that may read the load.
    func addActivity(_ s: PCState) {
        guard let client, let station = s.station, permissions?.contains("stats") ?? true else { return }
        let item = NSMenuItem(title: L("deck.activity"), action: nil, keyEquivalent: "")
        item.submenu = DeckActivityMenu(client: client, station: station)
        menu.addItem(item)
    }
}
