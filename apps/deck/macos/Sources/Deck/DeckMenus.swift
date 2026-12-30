import AppKit

extension AppDelegate {
    /// The engines and the station's own controls, appended to the menu.
    func addControls(_ s: PCState) {
        guard s.canControl, s.station != nil else { return }
        let off = busy != nil || s.queueRunning
        addSubmenu(L("deck.engines")) { enginesMenu($0, s, off) }
        addSubmenu(L("deck.manage")) { manageMenu($0, s, off) }
    }

    /// The station goes on while the question is open. If the engine has stopped, nothing is left to do; if stopping it
    /// would now cut off something else, that is another question.
    private func askStop(_ e: Station.Engine, of station: Station) {
        let client = client
        guard client != nil, askStation(e.stop_confirm.map(afterQuestion) ?? "", client?.station,
                                              title: L("panel.askStop", e.title), ok: L("panel.askStopOK")), state?.canControl == true,
              let now = state?.station, let engine = now.engines.first(where: { $0.engine_id == e.engine_id }), engine.on
        else { return }
        if stopsTheSame(e, of: station, as: engine, of: now) { stopEngine(engine) } else { askStop(engine, of: now) }
    }

    /// Not all of the state: the speed of the last answer changes all the time.
    func stopsTheSame(_ a: Station.Engine, of before: Station, as b: Station.Engine, of now: Station) -> Bool {
        a.preset == b.preset && a.stop_confirm == b.stop_confirm && before.busy == now.busy
    }

    private func enginesMenu(_ m: NSMenu, _ s: PCState, _ off: Bool) {
        guard let station = s.station else { return }
        for e in station.engines {
            let head = NSMenuItem(title: e.title, action: nil, keyEquivalent: "")
            let sub = NSMenu(title: e.title)
            sub.autoenablesItems = false
            sub.addItem(control(e.on ? L("menu.stopEngine", e.title) : L("menu.startEngine", e.title),
                                detail: e.detail, enabled: !off) { [weak self] in
                guard let self else { return }
                if e.on { self.askStop(e, of: station) } else { self.startEngine(e) }
            })
            if !e.presets.isEmpty, sub.numberOfItems > 0 { sub.addItem(.separator()) }
            for p in e.presets {
                if e.on && e.preset == p.preset_id {
                    let i = control(deckPresetTitle(p.title), detail: p.detail, enabled: false) {}
                    i.state = .on
                    sub.addItem(i)
                } else if let mode = p.requires_mode, station.action(mode)?.active != true {
                    if mode == "mode.server", station.action(mode) != nil, e.engine_id == s.chat?.engine_id {
                        sub.addItem(control(deckPresetTitle(p.title), detail: p.detail, enabled: !off) { [weak self] in
                            self?.serverThenStartChat(p.preset_id)
                        })
                    } else {
                        sub.addItem(control(deckPresetTitle(p.title), detail: (p.detail.map { $0 + "\n" } ?? "") + (station.action(mode)?.title ?? mode), enabled: false) {})
                    }
                } else {
                    sub.addItem(control(deckPresetTitle(p.title), detail: p.detail, enabled: !off) { [weak self] in
                        self?.startEngine(e, preset: p.preset_id)
                    })
                }
            }
            head.submenu = sub
            m.addItem(head)
        }
    }

    private func manageMenu(_ m: NSMenu, _ s: PCState, _ off: Bool) {
        guard let station = s.station else { return }
        var order: [String?] = []
        var groups: [String?: [Station.Action]] = [:]
        for a in station.actions {
            if groups[a.group] == nil { order.append(a.group) }
            groups[a.group, default: []].append(a)
        }
        for g in order {
            if m.numberOfItems > 0 { m.addItem(.separator()) }
            for a in groups[g] ?? [] {
                let on = a.active == true
                let i = control(a.title, detail: a.detail, enabled: !on && !off) { [weak self] in
                    self?.performStationAction(a)
                }
                if on { i.state = .on }
                m.addItem(i)
            }
        }
        if station.engines.filter({ $0.on }).count > 1 {
            if m.numberOfItems > 0 { m.addItem(.separator()) }
            m.addItem(control(L("menu.stopAll"), detail: nil, enabled: !off) { [weak self] in self?.confirmStopAll() })
        }
    }

    /// Puts the presets of one engine up under the pointer, for the row of the deck header.
    func showDeckPresets(_ engine: Station.Engine) {
        let client = self.client
        // a menu still tracking would take the click, so it is put away first
        menu.cancelTracking()
        onRunLoop { [weak self] in
            guard let self, self.current(client), let s = self.state,
                  s.canControl, self.busy == nil, !s.queueRunning,
                  let station = s.station,
                  let at = station.engines.firstIndex(where: { $0.engine_id == engine.engine_id }),
                  station.engines[at].preset == engine.preset else { return }
            // a fresh, transient menu: nothing here is left attached to the deck
            let tmp = NSMenu(title: engine.title)
            tmp.autoenablesItems = false
            self.enginesMenu(tmp, s, false)
            guard at < tmp.items.count else { return }
            let head = tmp.items[at]
            guard let sub = head.submenu else { return }
            // detach the submenu from the item it was built under
            head.submenu = nil
            tmp.removeItem(head)
            guard sub.numberOfItems > 0 else { return }
            sub.popUp(positioning: sub.items.first, at: NSEvent.mouseLocation, in: nil)
        }
    }

    /// Gives the top level of the deck its symbols and folds the managing commands under the station.
    func decorateDeckMenu() {
        let symbols = ["deck.engines": "cpu", "deck.tools": "square.grid.2x2",
                       "deck.results": "clock", "deck.pipelines": "arrow.triangle.branch", "menu.station": "desktopcomputer",
                       "deck.activity": "chart.bar"]
        for (title, name) in symbols {
            guard let item = menu.items.first(where: { $0.submenu != nil && $0.title == L(title) }),
                  let image = NSImage(systemSymbolName: name, accessibilityDescription: item.title) else { continue }
            item.image = image
        }
        // the managing commands belong to the station they are about, and keep their targets
        guard let manage = menu.items.first(where: { $0.submenu != nil && $0.title == L("deck.manage") }),
              let stationItem = menu.items.first(where: { $0.submenu != nil && $0.title == L("menu.station") }),
              let stationMenu = stationItem.submenu, let source = manage.submenu else { return }
        manage.submenu = nil
        if let at = menu.items.firstIndex(of: manage) { menu.removeItem(at: at) }
        stationMenu.autoenablesItems = false
        if stationMenu.items.last?.isSeparatorItem != true { stationMenu.addItem(.separator()) }
        for child in source.items {
            source.removeItem(child)
            if child.isSeparatorItem, stationMenu.items.last?.isSeparatorItem == true { continue }
            stationMenu.addItem(child)
        }
    }

    private func control(_ title: String, detail: String?, enabled: Bool, _ body: @escaping () -> Void) -> NSMenuItem {
        let i = NSMenuItem(title: title, action: #selector(clicked(_:)), keyEquivalent: "")
        i.target = self
        i.representedObject = ActionBox(body)
        i.isEnabled = enabled
        i.toolTip = detail
        return i
    }

    /// Fills and attaches a submenu, skipping it entirely when it ends up empty.
    private func addSubmenu(_ title: String, _ fill: (NSMenu) -> Void) {
        let m = NSMenu(title: title)
        m.autoenablesItems = false
        fill(m)
        guard m.numberOfItems > 0 else { return }
        let i = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        i.submenu = m
        menu.addItem(i)
    }
}
