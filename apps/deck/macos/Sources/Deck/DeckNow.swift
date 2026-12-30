import AppKit

/// The top of the menu: what waits for the user, what has failed and what the station does now, whoever started it.
extension AppDelegate {
    private static let rows = 4

    // MARK: runs

    /// The unfinished runs without those that wait for the user; the app's own one first.
    var tasks: [VersoRun] {
        [currentRun].compactMap { $0 }.filter { !$0.needsConsent }
            + activeRuns.filter { $0.run_id != currentRun?.run_id && !$0.needsConsent }
    }

    /// The runs that go on only with the user's consent, one of each pipeline.
    var waitingRuns: [VersoRun] {
        var pipelines = Set<String>()
        return activeRuns.filter { run in run.needsConsent && (run.pipeline_id.map { pipelines.insert($0).inserted } ?? true) }
    }

    func runsChanged(_ event: VersoClient.RunEvent, from client: VersoClient) {
        guard current(client) else { return }
        runsHeard += 1
        switch event {
        case let .now(runs):
            activeRuns = runs
            recentLoaded = false   // what ended without a connection is asked for at the next refresh
        case let .changed(run):
            let at = activeRuns.firstIndex { $0.run_id == run.run_id }
            if run.isFinal {
                if let at { activeRuns.remove(at: at) }
                endRow(run)
                remember(run)
            } else if let at { activeRuns[at] = run } else { activeRuns.append(run) }
        }
        changed()
    }

    func title(of run: VersoRun) -> String {
        if run.run_id == currentRun?.run_id, let busy { return busy }
        let tool = catalog.first { $0.tool_id == run.tool_id }?.title ?? run.tool_id ?? run.run_id
        let pipeline = pipelines.first { $0.pipeline_id == run.pipeline_id }?.name
        return pipeline == tool ? tool : [pipeline, tool].compactMap { $0 }.joined(separator: " · ")
    }

    private func line(_ run: VersoRun, _ title: String) -> String {
        var parts = [title]
        if run.status == "running", let value = run.progress?.value { parts.append("\(Int(min(1, max(0, value)) * 100))%") }
        else { parts.append(L("deck." + run.status)) }
        if let left = run.estimate?.left { parts.append(left) }
        return parts.joined(separator: " · ")
    }

    // MARK: rows

    /// Above everything else: the runs that wait for the user, then the last failure.
    func addWaiting() {
        guard let client else { return }
        let may = state?.canControl == true
        for run in waitingRuns.prefix(Self.rows) {
            let title = title(of: run)
            let sub = NSMenu()
            sub.autoenablesItems = false
            if let why = run.wait_summary { sub.addItem(note(why)); sub.addItem(.separator()) }
            if may {
                sub.addItem(command(L("deck.pipeline.allow"), enabled: !asking) { self.allow(run, title, client) })
            } else {
                sub.addItem(note(L("deck.allowElsewhere")))
            }
            sub.addItem(command(L("deck.cancel"), enabled: !asking) { self.cancel(run, title, client) })
            let words = { may ? L("deck.waits", $0) : $0 + " · " + L("deck.waitsForConsent") }
            addRow(words(fit(title, beside: words(""))), "hand.raised.fill", sub)
        }
        if let error = lastError, Date().timeIntervalSince(error.at) < 300 {
            add(L("deck.lastError", fit(error.text, beside: L("deck.lastError", ""))), "exclamationmark.triangle.fill") { self.showError(error.text) }
            menu.items.last?.toolTip = error.text
        }
        if menu.numberOfItems > 0 { menu.addItem(.separator()) }
    }

    /// Under the station: an action of the app, then the runs, each with its progress and a way to cancel it.
    func addTasks() {
        // the start of a model is what the button below says
        if let busy, currentRun == nil, startingPreset == nil {
            addInfo(fit(busy), "hourglass")
            busyRow = menu.items.last
        }
        guard let client else { return }
        let runs = tasks
        for run in runs.prefix(Self.rows) {
            let title = title(of: run)
            let sub = NSMenu()
            sub.autoenablesItems = false
            if let why = run.wait_summary { sub.addItem(note(why)); sub.addItem(.separator()) }
            sub.addItem(command(L("deck.cancel"), enabled: run.status != "cancelling") { self.cancel(run, title, client) })
            let name = fit(title, beside: line(run, ""))
            addRow(line(run, name), run.status == "queued" ? "clock" : "hourglass", sub)
            taskRows[run.run_id] = (menu.items.last!, name)
        }
        if runs.count > Self.rows { addInfo(L("deck.moreTasks", runs.count - Self.rows)) }
    }

    /// The menu is open: what is in it keeps its place, only the words and numbers of these rows change.
    func updateOpenMenu() {
        if let station = state?.station, let header = menu.items.compactMap({ $0.view as? DeckHeader }).first {
            header.render(station: station, stats: shownStats)
        }
        updateChatButton()
        busyRow?.title = busy.map { fit($0) } ?? lastError.map { fit($0.text) } ?? justDone?.title ?? busyRow?.title ?? ""
        for run in tasks { if let row = taskRows[run.run_id] { row.item.title = line(run, row.title) } }
    }

    /// A run in the open menu is over: its row stays where it is and says how it ended.
    func endRow(_ run: VersoRun) {
        guard menuOpen, let row = taskRows.removeValue(forKey: run.run_id) else { return }
        row.item.title = row.title + " · " + L("deck." + run.status)
        row.item.submenu?.items.forEach { $0.isEnabled = false }
    }

    private func addRow(_ title: String, _ symbol: String, _ sub: NSMenu) {
        let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        item.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
        item.submenu = sub
        menu.addItem(item)
    }

    private func note(_ text: String) -> NSMenuItem {
        let item = NSMenuItem(title: text, action: nil, keyEquivalent: "")
        item.isEnabled = false
        return item
    }

    /// A description or an error can be of any length, and the menu is as wide as its longest row: what does not fit
    /// under the header is cut. `beside` — the rest of the row; `row` — the width of a row in a submenu, which has no header.
    func fit(_ text: String, beside: String = "", in row: CGFloat = DeckHeader.width) -> String {
        let font = NSFont.menuFont(ofSize: 0)
        let width = { (s: String) in (s as NSString).size(withAttributes: [.font: font]).width }
        // the margins, the symbol and the arrow of the submenu
        let room = row - 72 - width(beside)
        let line = text.split(whereSeparator: \.isNewline).joined(separator: " ")
        guard width(line) > room else { return line }
        var cut = Substring(line)
        while cut.count > 8, width(cut + "…") > room { cut = cut.dropLast() }
        return cut.trimmingCharacters(in: .whitespaces) + "…"
    }

    // MARK: actions

    private func allow(_ run: VersoRun, _ title: String, _ client: VersoClient) {
        guard askStation(run.wait_summary ?? "", client.station, title: L("deck.switch", title), ok: L("confirm.startOK")),
              state?.canControl == true else { return }
        send {
            if let pipeline = run.pipeline_id { try await client.pipeline(pipeline, .allowEngineSwitch) }
            else { _ = try await client.allowEngineSwitch(run.run_id) }
        }
    }

    private func cancel(_ run: VersoRun, _ title: String, _ client: VersoClient) {
        guard askCancel(title, client) else { return }
        send {
            if let pipeline = run.pipeline_id { try await client.pipeline(pipeline, .cancel) }
            else { try await client.cancelRun(run.run_id) }
        }
    }

    func askCancel(_ title: String, _ client: VersoClient) -> Bool {
        askStation("", client.station, title: L("deck.cancelAsk", title), ok: L("deck.cancelOK"), no: L("deck.cancelNo"))
    }

    /// A command about a run that is not a job of the app: what comes of it is seen in the rows.
    func send(_ body: @escaping () async throws -> Void) {
        Task {
            do { try await body() }
            catch { notify((error as? VersoError)?.text ?? error.localizedDescription) }
            refresh()
        }
    }

    /// The whole text of the last failure; read, it leaves the menu and the tab.
    private func showError(_ text: String) {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = L("deck.failed")
        alert.informativeText = text
        alert.addButton(withTitle: L("deck.close"))
        alert.addButton(withTitle: L("deck.copy"))
        NSApp.activate(ignoringOtherApps: true)
        if alert.runModal() == .alertSecondButtonReturn { copyText(text) }
        if lastError?.text == text { lastError = nil }
        changed()
    }

    // MARK: the chat model

    private func presetKey(_ engine: Station.Engine) -> String { "lastPreset.\(profile?.name ?? "").\(engine.engine_id)" }

    /// The preset the chat model ran with last, whoever started it.
    func rememberPreset() {
        guard let engine = state?.chat, engine.on, let preset = engine.preset, profile != nil else { return }
        let key = presetKey(engine), d = UserDefaults.standard
        if d.string(forKey: key) != preset { d.set(preset, forKey: key) }
    }

    /// What the button starts: the last preset the station still has, or its first one.
    var lastPreset: String? {
        guard let engine = state?.chat else { return nil }
        let last = UserDefaults.standard.string(forKey: presetKey(engine))
        return (engine.presets.first { $0.preset_id == last } ?? engine.presets.first)?.preset_id
    }

    func startLastChat() {
        guard let s = state else { return }
        if let p = lastPreset, s.presets.contains(where: { $0.key == p && $0.serverOnly }), !s.server { serverThenStartChat(p) }
        else { startChat(lastPreset) }
    }
}
