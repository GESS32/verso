import AppKit

extension AppDelegate {
    func command(_ title: String, enabled: Bool = true, _ body: @escaping () -> Void) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: #selector(clicked(_:)), keyEquivalent: "")
        item.target = self
        item.isEnabled = enabled
        item.representedObject = ActionBox(body)
        return item
    }

    func addCatalog(available: Bool) {
        guard let profile, let client else { return }
        let key = "deckPins." + profile.name
        let pins = UserDefaults.standard.stringArray(forKey: key) ?? []
        let tools = NSMenu()
        tools.autoenablesItems = false
        let favorites = NSMenu()
        favorites.autoenablesItems = false
        for tool in catalog {
            let pinned = pins.contains(tool.tool_id)
            let item = command(tool.title + "…", enabled: available && tool.available) {
                guard let input = deckForm(title: tool.title, summary: tool.summary, schema: tool.schema),
                      self.current(client) else { return }
                self.launch(tool, input: input)
            }
            item.toolTip = tool.reason ?? tool.summary
            if pinned {
                item.image = NSImage(systemSymbolName: "star.fill", accessibilityDescription: nil)
                menu.addItem(item.copy() as! NSMenuItem)
            }
            tools.addItem(item)
            let toggle = command(tool.title) {
                let updated = pinned ? pins.filter { $0 != tool.tool_id } : pins + [tool.tool_id]
                UserDefaults.standard.set(updated, forKey: key)
                self.rebuild()
            }
            toggle.state = pinned ? .on : .off
            favorites.addItem(toggle)
        }
        if !catalog.isEmpty {
            tools.addItem(.separator())
            tools.addItem(withTitle: L("deck.pins"), action: nil, keyEquivalent: "").submenu = favorites
            menu.addItem(withTitle: L("deck.tools"), action: nil, keyEquivalent: "").submenu = tools
        }
        addRecent(client)
        addPipelines(client)
    }

    /// The latest pipelines, whoever started them, each with what can be done about it now.
    private func addPipelines(_ client: VersoClient) {
        guard !pipelines.isEmpty else { return }
        let list = NSMenu()
        list.autoenablesItems = false
        for pipeline in pipelines {
            let left = pipeline.estimate?.left.map { " · " + $0 } ?? ""
            let status = pipeline.needsConsent ? L("deck.waitsForConsent") : L("deck." + pipeline.status)
            let item = NSMenuItem(title: pipeline.name + " · " + status + left, action: nil, keyEquivalent: "")
            let send = { (command: VersoClient.PipelineCommand) in
                self.send { try await client.pipeline(pipeline.pipeline_id, command) }
            }
            let actions = NSMenu()
            actions.autoenablesItems = false
            if pipeline.needsConsent && state?.canControl == true {
                actions.addItem(command(L("deck.pipeline.allow")) {
                    guard self.askStation("", client.station, title: L("deck.switch", pipeline.name), ok: L("confirm.startOK")) else { return }
                    send(.allowEngineSwitch)
                })
            }
            if pipeline.canResume {
                actions.addItem(command(L("deck.pipeline.resume")) { send(.resume) })
            }
            if !pipeline.isFinal {
                actions.addItem(command(L("deck.pipeline.cancel")) {
                    if self.askCancel(pipeline.name, client) { send(.cancel) }
                })
            }
            if actions.numberOfItems > 0 { item.submenu = actions } else { item.isEnabled = false }
            list.addItem(item)
        }
        menu.addItem(withTitle: L("deck.pipelines"), action: nil, keyEquivalent: "").submenu = list
    }

    func track(_ run: VersoRun, client: VersoClient) {
        guard self.current(client) else { return }
        currentRun = run.isFinal ? nil : run
        ownRuns.insert(run.run_id)
        if run.isFinal {
            remember(run)
            activeRuns.removeAll { $0.run_id == run.run_id }
            endRow(run)
        }
        if let seconds = run.estimate?.seconds { busyExpected = seconds }
        changed()
    }

    /// `waiting` — the ID of a run that waited for the user's consent and has it now (`askSwitch`).
    func launch(_ tool: VersoTool, input: [String: Any], waiting: String? = nil) {
        act(busyText: tool.title, icon: "hammer", expected: 30, doneNote: L("deck.done", tool.title), alwaysNotify: true) { client in
            var run: VersoRun
            if let waiting {
                run = try await client.allowEngineSwitch(waiting)
            } else {
                var fields = input
                for (key, value) in input {
                    if let url = value as? URL {
                        fields[key] = ["upload_id": try await client.upload(url)]
                    } else if let urls = value as? [URL] {
                        var files: [[String: String]] = []
                        for url in urls { files.append(["upload_id": try await client.upload(url)]) }
                        fields[key] = files
                    }
                }
                guard self.current(client) else { throw CancellationError() }
                run = try await client.createRun(tool: tool.tool_id, input: fields)
            }
            run = try await client.follow(run) { run in
                self.track(run, client: client)
                if run.wait_reason == "engine_switch_needed" && waiting == nil {
                    try await self.askSwitch(run, client: client, title: L("deck.switch", tool.title), run.wait_summary ?? "",
                                             ok: L("confirm.startOK")) {
                        self.launch(tool, input: input, waiting: run.run_id)
                    }
                }
            }
            self.track(run, client: client)
            if run.status == "cancelled" { throw CancellationError() }
            if run.status != "succeeded" {
                throw VersoError(kind: .server, code: run.error?.code, text: run.error?.shown ?? L("deck.failed"))
            }
        }
    }
}
