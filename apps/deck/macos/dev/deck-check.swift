import AppKit
import SwiftUI

/// Minimal DeckIntegration for the switch rules only: no program, no side effects.
private final class FakeIntegration: DeckIntegration {
    let id: String
    let requires: [String]
    private(set) var started = 0
    private(set) var stopped = 0
    private(set) var changed = 0

    init(_ id: String, requires: [String] = []) {
        self.id = id
        self.requires = requires
    }

    var installed: Bool { true }
    func start(_ deck: AppDelegate) { started += 1 }
    func stop(_ deck: AppDelegate) { stopped += 1 }
    func integrationsChanged(_ deck: AppDelegate) { changed += 1 }
}

@main
enum DeckCheck {
    @MainActor static func main() throws {
        _ = NSApplication.shared
        let app = AppDelegate()
        app.menu.autoenablesItems = false
        let json = #"""
        {"controllable":true,"engines":[
          {"engine_id":"a","title":"Alpha","kind":"new","state":"running","presets":[]},
          {"engine_id":"b","title":"Beta","kind":"other","state":"starting","presets":[]}
        ],"actions":[{"action_id":"x","title":"X"},{"action_id":"y","title":"Y","group":"test","active":true}]}
        """#
        let station = try JSONDecoder().decode(Station.self, from: Data(json.utf8))
        let user = PCState(station: station, permissions: [])
        app.addControls(user)
        precondition(app.menu.numberOfItems == 0)
        let admin = PCState(station: station, permissions: ["station.control"])
        app.addControls(admin)
        precondition(app.menu.numberOfItems == 2)
        let engines = app.menu.items[0].submenu!
        precondition(engines.numberOfItems == 2)
        let actions = app.menu.items[1].submenu!
        precondition(actions.items.first?.title == "X")
        precondition(actions.items.last?.title == L("menu.stopAll"))
        // a question about stopping an engine stays the same while a model writes, not when something else would stop
        func later(_ from: String, _ to: String) throws -> Station {
            try JSONDecoder().decode(Station.self, from: Data(json.replacingOccurrences(of: from, with: to).utf8))
        }
        let faster = try later(#""state":"running""#, #""state":"running","speed":{"tokens_per_second":40,"tokens":9}"#)
        let working = try later(#""controllable":true"#, #""controllable":true,"busy":"a run""#)
        precondition(faster != station && app.stopsTheSame(station.engines[0], of: station, as: faster.engines[0], of: faster))
        precondition(!app.stopsTheSame(station.engines[0], of: station, as: working.engines[0], of: working))
        app.menu.removeAllItems()
        app.busy = "Testing"
        app.addControls(admin)
        precondition(!app.menu.items[0].submenu!.items[0].submenu!.items[0].isEnabled)
        // Only what the contract requires: no actions, no presets, an engine the station cannot tell about
        let lean = try JSONDecoder().decode(Station.self, from: Data(#"""
        {"controllable":true,"engines":[{"engine_id":"c","title":"Gamma","kind":"chat","state":"unknown"}]}
        """#.utf8))
        precondition(lean.actions.isEmpty && lean.engines[0].presets.isEmpty && !lean.engines[0].on)
        app.menu.removeAllItems()
        app.addControls(PCState(station: lean, permissions: ["station.control"]))
        precondition(app.menu.items.first?.submenu?.numberOfItems == 1)
        app.menu.removeAllItems()
        // A station without a GPU sends no vram: the readings it has stay, the missing ones are null for the tab
        let noGPU = PCStats(json: Data(#"{"cpu":7,"ram_total":16000000}"#.utf8))!
        precondition(noGPU.cpu == 7 && noGPU.absent.isSuperset(of: ["vram", "ram"]))
        precondition(noGPU.json["vramUsed"] is NSNull && noGPU.json["memUsed"] is NSNull)
        let stats = PCStats(json: Data(#"{"vram":0,"ram":12000000,"ram_total":16000000,"cpu":5}"#.utf8))!
        let plain = DeckHeader(name: "Test", station: station, stats: nil)
        let full = DeckHeader(name: "Test", station: station, stats: stats)
        precondition(plain.frame.height > 60 && full.frame.height > plain.frame.height)
        app.menu.removeAllItems()
        app.profile = VersoProfile(name: "Test", urls: ["http://localhost"], fingerprint: nil, token: "")
        app.client = VersoClient(app.profile!)
        app.catalog = [VersoTool(["tool_id": "new/thing", "available": true, "title": "Sample"])!]
        UserDefaults.standard.register(defaults: ["deckPins.Test": ["new/thing"]])
        app.addCatalog(available: true)
        precondition(app.menu.items.first?.title == "Sample…")
        precondition(app.menu.items.first?.representedObject is ActionBox)
        precondition(app.menu.items.last?.submenu?.items.first?.isEnabled == true)
        let run = try JSONDecoder().decode(VersoRun.self, from: Data(#"{"run_id":"a","status":"running","progress":{"value":0.4}}"#.utf8))
        app.currentRun = run
        // Updates: the newest release of Deck itself, whatever order and whatever else is in the list
        let releases = Data(#"""
        [{"tag_name":"station-v9.0.0","html_url":"https://x/s"},{"tag_name":"deck-v0.9.0","html_url":"https://x/9"},
         {"tag_name":"deck-v0.10.0","html_url":"https://x/10","prerelease":true},{"tag_name":"deck-v0.11.0-beta.1","html_url":"https://x/b"},
         {"tag_name":"deck-v0.12.0","html_url":"https://x/d","draft":true}]
        """#.utf8)
        precondition(DeckUpdates.newest(in: releases, above: "0.2.0") == NewVersion(version: "0.10.0", url: "https://x/10"))
        precondition(DeckUpdates.newest(in: releases, above: "0.10.0") == nil)
        precondition(DeckUpdates.newest(in: releases, above: "0.10.0-rc.1")?.version == "0.10.0", "a prerelease gets its release")
        precondition(DeckUpdates.newest(in: releases, above: "0.10.1-rc.1") == nil)
        precondition(DeckUpdates.newest(in: Data(#"{"message":"rate limit"}"#.utf8), above: "0.2.0") == nil)
        precondition(DeckUpdates.fromHomebrew(URL(fileURLWithPath: "/opt/homebrew/Cellar/verso-deck/0.1.0/Verso Deck.app")))
        precondition(!DeckUpdates.fromHomebrew(URL(fileURLWithPath: "/Applications/Verso Deck.app")))
        app.menu.removeAllItems()
        app.addUpdates()
        precondition(app.menu.numberOfItems == 0)
        app.stationUpdate = NewVersion(version: "0.3.0", url: "https://x/s")
        app.addUpdates()
        precondition(app.menu.items.first?.title == L("update.station", "0.3.0") + "…")
        app.stationUpdating = true
        app.menu.removeAllItems()
        app.addUpdates()
        precondition(app.menu.numberOfItems == 1 && app.menu.items.first?.title == L("update.stationRuns"))
        app.stationUpdating = false
        app.stationRestarts = true
        app.menu.removeAllItems()
        app.addUpdates()
        precondition(app.menu.numberOfItems == 1 && app.menu.items.first?.title == L("update.stationRestarts"))
        app.stationRestarts = false
        app.stationUpdate = nil
        app.menu.removeAllItems()
        // Pipelines: what can be done depends on the state, and only who controls the station gives the consent
        app.pipelines = try JSONDecoder().decode([VersoPipeline].self, from: Data(#"""
        [{"pipeline_id":"p1","name":"Clip","status":"running","nodes":[
            {"run":{"run_id":"r","status":"queued","wait_reason":"engine_switch_needed"}}]},
         {"pipeline_id":"p2","name":"Album","status":"failed"},{"pipeline_id":"p3","name":"Post","status":"succeeded"}]
        """#.utf8))
        for (state, allowed) in [(admin, true), (user, false)] {
            app.menu.removeAllItems()
            app.state = state
            app.addCatalog(available: true)
            let list = app.menu.items.first(where: { $0.title == L("deck.pipelines") })!.submenu!
            let titles = list.items.map { $0.submenu?.items.map(\.title) ?? [] }
            let allow = allowed ? [L("deck.pipeline.allow")] : []
            precondition(titles == [allow + [L("deck.pipeline.cancel")], [L("deck.pipeline.resume")], []])
            precondition(list.items[0].title == "Clip · " + L("deck.waitsForConsent") && !list.items[2].isEnabled)
        }
        app.state = nil
        precondition(app.snapshot.progress == 0.4)
        let schema: [String: Any] = ["required": ["quality"], "properties": [
            "quality": ["type": "string", "enum": ["low", "high"], "default": "high"],
            "count": ["type": "integer", "default": 3],
            "flag": ["type": "boolean", "default": true],
            "image": ["type": "object", "format": "verso-upload"]
        ]]
        let input = deckForm(title: "Test", summary: "", schema: schema) { alert in
            precondition(alert.accessoryView!.frame.height > 100)
            return true
        }
        precondition(input?["quality"] as? String == "high")
        precondition(input?["flag"] as? Bool == true)
        precondition(input?["count"] as? Int == 3)
        precondition(input?["image"] == nil)
        // Again with changes: the values of the run, a null one is the default, a file is not taken over
        let again = deckForm(title: "Test", summary: "", schema: schema, values: [
            "quality": "low", "flag": false, "count": NSNull(), "image": ["upload_id": "u"], "gone": 1]) { _ in true }
        precondition(again?["quality"] as? String == "low" && again?["flag"] as? Bool == false)
        precondition(again?["count"] as? Int == 3 && again?["image"] == nil && again?["gone"] == nil)
        // A list that may stay unset starts so: its first value is nobody's choice
        let optional: [String: Any] = ["properties": ["range": ["type": "string", "enum": ["day", "week"]]]]
        precondition(deckForm(title: "Test", summary: "", schema: optional) { _ in true }?["range"] == nil)
        precondition(deckForm(title: "Test", summary: "", schema: optional, values: ["range": "week"]) { _ in true }?["range"] as? String == "week")
        try resultChecks(app)
        rightsChecks(app, admin)
        // The order of the manifest, not of the alphabet
        let ordered: [String: Any] = ["x-verso-order": ["video", "gone", "format"],
                                      "properties": ["format": ["title": "Format"], "video": ["title": "Video"], "a": ["title": "A"]]]
        precondition(deckFields(ordered) == ["video", "format", "a"] && deckFields(["properties": ["b": [:], "a": [:]]]) == ["a", "b"])
        _ = deckForm(title: "Order", summary: "", schema: ordered) { alert in
            @MainActor func labels(_ view: NSView) -> [String] {
                ((view as? NSTextField).map { $0.isEditable ? [] : [$0.stringValue] } ?? []) + view.subviews.flatMap(labels)
            }
            let shown = labels(alert.accessoryView!).filter(["Format", "Video", "A"].contains)
            precondition(shown == ["Video", "Format", "A"], "\(shown)")
            return false
        }
        // A list of files: from two to three of them, as one value
        func fileButton(_ view: NSView?) -> FileButton? {
            (view as? FileButton) ?? view?.subviews.lazy.compactMap { fileButton($0) }.first
        }
        let clips = ["a.mp4", "b.mp4"].map { URL(fileURLWithPath: "/tmp/" + $0) }
        var tries = [clips.prefix(1), clips.prefix(2)].map(Array.init)
        let picked = deckForm(title: "Join", summary: "", schema: ["required": ["clips"], "properties": ["clips": [
            "type": "array", "minItems": 2, "maxItems": 3, "items": ["type": "object", "format": "verso-upload"]
        ]]]) { alert in
            guard !tries.isEmpty, let button = fileButton(alert.accessoryView) else { return false }
            precondition(button.count == 2...3)
            button.urls = tries.removeFirst()
            return true
        }
        precondition(tries.isEmpty && picked?["clips"] as? [URL] == clips, "one file is not enough, two are")
        app.menu.removeAllItems()
        app.busy = nil
        app.addControls(admin)
        precondition(app.menu.numberOfItems == 2)
        let stationItem = NSMenuItem(title: L("menu.station"), action: nil, keyEquivalent: "")
        let stationMenu = NSMenu(title: L("menu.station"))
        stationMenu.autoenablesItems = false
        stationItem.submenu = stationMenu
        app.menu.addItem(stationItem)
        app.decorateDeckMenu()
        precondition(app.menu.items.allSatisfy { $0.title != L("deck.manage") })
        precondition(stationMenu.items.contains { $0.title == "X" })
        precondition(stationMenu.items.contains { $0.title == L("menu.stopAll") })
        precondition(app.menu.items.first(where: { $0.title == L("deck.engines") })?.image != nil)
        precondition(app.menu.items.first(where: { $0.title == L("deck.tools") })?.image == nil)
        // The tab gets names, questions and modes from the station; without them it gets no such keys
        let named = try JSONDecoder().decode(Station.self, from: Data(#"""
        {"controllable":true,"engines":[
          {"engine_id":"m","title":"Chat model","kind":"chat","state":"running","preset":"long","stop_confirm":"Stop it? Answers are cut off",
           "presets":[{"preset_id":"long","title":"Long · 256k"}]},
          {"engine_id":"p","title":"Pictures","kind":"images","state":"stopped"}],
         "actions":[{"action_id":"mode.server","title":"S","group":"mode","active":true},{"action_id":"mode.desktop","title":"D","group":"mode"},
          {"action_id":"poweroff","title":"Off","confirm":"Power off?"}]}
        """#.utf8))
        func tabState(_ s: PCState) throws -> [String: Any] {
            app.state = s
            return try JSONSerialization.jsonObject(with: app.handle(path: "/state", query: [:]).1) as! [String: Any]
        }
        let namedState = PCState(station: named, permissions: ["station.control"])
        let tab = try tabState(namedState)
        precondition(tab["chatOn"] as? Bool == true && tab["chatTitle"] as? String == "Chat model" && tab["chatStop"] as? String == "Answers are cut off")
        precondition(tab["imgOn"] as? Bool == false && tab["imgTitle"] as? String == "Pictures" && tab["modes"] as? Bool == true)
        precondition((tab["sig"] as? String)?.hasPrefix("chat=long|img=|mode=s|at=") == true, "\(tab["sig"] ?? "")")
        precondition(namedState.chatLabel == "Chat model · Long · 256k" && named.action("poweroff")?.confirm == "Power off?")
        let bare = try tabState(PCState(station: lean, permissions: ["station.control"]))
        precondition(bare["modes"] as? Bool == false && bare["imgTitle"] == nil && bare["chatStop"] is NSNull)
        app.state = nil
        precondition(afterQuestion("Power off?") == "Power off?" && afterQuestion("Cut off") == "Cut off")
        // Atoll's protocol: the JSON its own models gave for the same tab and activity (recorded 2026-12-26)
        func sent(_ value: some Encodable, is expected: String) -> Bool {
            let json = try! JSONSerialization.jsonObject(with: JSONEncoder().encode(value)) as! NSDictionary
            return json == (try! JSONSerialization.jsonObject(with: Data(expected.utf8)) as! NSDictionary)
        }
        let red = NotchColor(red: 1, green: 0, blue: 0), redJSON = #"{"red":1,"green":0,"blue":0,"alpha":1}"#
        let font = #"{"size":12,"weight":"regular","design":"default","isMonospacedDigit":true}"#
        let common = #""bundleIdentifier":"b","priority":"normal","metadata":{},"accentColor":\#(redJSON)"#
        precondition(sent(NotchTab(id: "t", bundleIdentifier: "b", accentColor: red, tab: .init(
            preferredHeight: 276, webContent: .init(html: "x", preferredHeight: 224), allowWebInteraction: true, contentLayout: "contentOnly")), is: #"""
            {"id":"t",\#(common),"tab":{"title":"Verso","iconSymbolName":"cpu","preferredHeight":276,"sections":[],"allowWebInteraction":true,
             "contentLayout":"contentOnly","webContent":{"html":"x","preferredHeight":224,"isTransparent":false,"allowLocalhostRequests":true,
             "allowRemoteRequests":false,"backgroundColor":{"red":0,"green":0,"blue":0,"alpha":1}}}}
            """#), "a web tab")
        precondition(sent(NotchTab(id: "t", bundleIdentifier: "b", accentColor: red, tab: .init(sections: [.init(title: "s", elements: [
            .text("a", font: NotchFont(size: 12, isMonospacedDigit: true)), .progress(.bar(), value: 0.5, color: red)])])), is: #"""
            {"id":"t",\#(common),"tab":{"title":"Verso","iconSymbolName":"cpu","allowWebInteraction":false,"sections":[{"title":"s","layout":"stack","elements":[
             {"text":{"_0":"a","alignment":"leading","font":\#(font)}},
             {"progress":{"_0":{"bar":{"height":4,"cornerRadius":2}},"value":0.5,"color":\#(redJSON)}}]}]}}
            """#), "a tab drawn by Atoll")
        for (icon, iconJSON) in [(NotchIcon.symbol(name: "cpu", size: 15, weight: "semibold"), #"{"symbol":{"name":"cpu","size":15,"weight":"semibold"}}"#),
                                 (.image(data: Data([1, 2, 3, 4]), size: CGSize(width: 22, height: 22), cornerRadius: 5),
                                  #"{"image":{"data":"AQIDBA==","size":[22,22],"cornerRadius":5}}"#)] {
            precondition(sent(NotchActivity(id: "a", bundleIdentifier: "b", title: "T", leadingIcon: icon,
                                                progressIndicator: .ring(diameter: 18, strokeWidth: 3, color: red), progress: 0.4, accentColor: red), is: #"""
                {"id":"a",\#(common),"title":"T","leadingIcon":\#(iconJSON),"trailingContent":{"none":{}},"progress":0.4,"allowsMusicCoexistence":true,
                 "progressIndicator":{"ring":{"diameter":18,"strokeWidth":3,"color":\#(redJSON)}},"centerTextStyle":"inheritUser",
                 "sneakPeekConfig":{"enabled":false,"showOnUpdate":false}}
                """#), "an activity")
        }
        // SSH: the host comes from the profile's address and must not become an ssh option or shell code
        precondition(StationSSH.host(of: "https://192.0.2.1:8443") == "192.0.2.1")
        precondition(StationSSH.host(of: "https://[2001:db8::1]:8443/") == "2001:db8::1")
        for bad in ["https://-oProxyCommand=x", "https://a'b", "https://a%27%3Bid", "https://a%20b", "station", ""] {
            precondition(StationSSH.host(of: bad) == nil, "accepted \(bad)")
        }
        precondition(StationSSH.hosts("https://b.test:2", ["https://a.test:1", "https://b.test:2"]) == ["b.test", "a.test"])
        precondition(StationSSH.hosts(nil, ["https://a.test:1", "https://a.test:3"]) == ["a.test"])
        // the window of an update: whatever is in the texts stays text
        precondition(StationSSH.script("b.test", running: "echo 'a' && b", after: "it's $(id)") == """
            #!/bin/bash
            clear
            printf '%s\\n\\n' 'b.test$ echo '\\''a'\\'' && b'
            /usr/bin/ssh -t -- 'b.test' 'echo '\\''a'\\'' && b' && printf '\\n%s\\n' 'it'\\''s $(id)'

            """)
        precondition(StationSSH.script("b.test", running: DeckUpdates.allowCommand, after: "").contains("@$USER.socket\"' &&"))
        precondition(StationSSH.forward(8080, hosts: ["127.0.0.1"]) == 8080)
        app.menu.removeAllItems()
        app.drawTool = "new/thing"
        app.addShortcuts(user, available: false)
        precondition(app.menu.numberOfItems == 1)
        func findButton(_ view: NSView, _ label: String) -> NSButton? {
            for sub in view.subviews {
                if let b = sub as? NSButton, b.accessibilityLabel() == label { return b }
                if let found = findButton(sub, label) { return found }
            }
            return nil
        }
        guard let box = app.menu.items.first?.view else { preconditionFailure("no shortcut view") }
        precondition(box.subviews.contains { $0 is NSStackView })
        let tile = findButton(box, L("deck.image"))
        precondition(tile != nil)
        precondition(tile?.isEnabled == false)
        precondition(tile?.target != nil)
        // DeckTile is file private, so compare the selector by name instead of #selector
        precondition(tile?.action == NSSelectorFromString("fire:"))
        // Disclosure: first click expands the header, second click restores the collapsed height
        let collapsed = full.frame.height
        guard let disclosure = findButton(full, L("deck.load")) else { preconditionFailure("no disclosure button") }
        disclosure.performClick(nil)
        precondition(full.frame.height > collapsed, "disclosure did not expand")
        guard let collapse = findButton(full, L("deck.load")) else { preconditionFailure("disclosure button vanished") }
        collapse.performClick(nil)
        precondition(abs(full.frame.height - collapsed) < 0.5, "disclosure did not restore")
        precondition(deckPresetTitle("🎭 Model — Test") == "Model — Test")
        // Optional PNG snapshot for visual QA: sample data only, no real data and no networking
        if let path = ProcessInfo.processInfo.environment["DECK_PREVIEW"], !path.isEmpty {
            let sample = #"""
            {"controllable":true,"mode":{"server":"active","group":"mode"},"engines":[
              {"engine_id":"chat","title":"Chat","kind":"chat","state":"running","preset":"long",
               "speed":{"tokens_per_second":121.2,"tokens":22},
               "presets":[{"preset_id":"long","title":"Nova4 DeepThinker · 1M"}]},
              {"engine_id":"comfy","title":"ComfyUI","kind":"images","state":"stopped","presets":[]}
            ],"actions":[{"action_id":"mode.server","title":"Server mode","group":"mode","active":true}]}
            """#
            let previewStation = try JSONDecoder().decode(Station.self, from: Data(sample.utf8))
            let previewStats = PCStats(json: Data(#"{"vram":16642998272,"vram_total":17072495001,"ram":54975581389,"ram_total":67108864000,"cpu":0,"gpu_busy":3,"gpu_w":16,"gpu_temp":45,"cpu_temp":37,"cpu_w":8,"disk_total":1000000000000,"disk_free":412000000000}"#.utf8))!
            let header = DeckHeader(name: "Verso", station: previewStation, stats: previewStats, address: "https://192.0.2.1", onEngine: { _ in })
            let width: CGFloat = 344
            app.menu.removeAllItems()
            app.state = PCState(station: previewStation, permissions: ["station.control"])
            app.addChatButton()
            app.addShortcuts(app.state!, available: true)
            app.state = nil
            let chatRow = app.menu.items.first!.view!, previewRow = app.menu.items.last!.view!
            app.menu.items.forEach { $0.view = nil }   // the menu would put them back in its own places
            let rowsHeight = chatRow.frame.height + previewRow.frame.height
            let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: width, height: header.frame.height + rowsHeight),
                                  styleMask: .borderless, backing: .buffered, defer: true)
            window.appearance = NSAppearance(named: .darkAqua)
            let content = NSView(frame: NSRect(x: 0, y: 0, width: width, height: header.frame.height + rowsHeight))
            content.wantsLayer = true
            content.layer?.backgroundColor = NSColor(calibratedWhite: 0.16, alpha: 1).cgColor
            window.contentView = content
            header.frame = NSRect(x: 0, y: content.frame.height - header.frame.height, width: width, height: header.frame.height)
            content.addSubview(header)
            content.addSubview(previewRow)
            content.addSubview(chatRow)
            chatRow.autoresizingMask = []
            chatRow.setFrameOrigin(NSPoint(x: 0, y: previewRow.frame.height))
            content.layoutSubtreeIfNeeded()
            // Layout regression checks: tile size, centred ink, hover area and full-tile hit testing
            func walk(_ v: NSView, _ match: (NSView) -> Bool, _ out: [NSView]) -> [NSView] {
                var found = out
                for sub in v.subviews {
                    if match(sub) { found.append(sub) }
                    found = walk(sub, match, found)
                }
                return found
            }
            func only<T>(_ v: NSView, _ kind: T.Type) -> T {
                guard let hit = walk(v, { $0 is T }, []).first as? T else { preconditionFailure("no \(kind)") }
                return hit
            }
            // Convert a subview frame into the tile, flipping the y axis when the tile is not flipped
            func rectIn(_ sub: NSView, of tile: NSView) -> NSRect {
                let r = sub.convert(sub.bounds, to: tile)
                return NSRect(x: min(r.minX, r.maxX), y: min(r.minY, r.maxY),
                              width: abs(r.width), height: abs(r.height))
            }
            let tiles = walk(previewRow, { $0 is NSButton }, [])
            precondition(tiles.count == 2, "expected two preview tiles")
            for tile in tiles {
                precondition(abs(tile.frame.height - 60) < 0.5, "tile height must stay 60")
                tile.updateTrackingAreas()
                precondition(tile.trackingAreas.contains { $0.options.contains(.inVisibleRect) },
                             "tile hover tracking area lost")
                let ink = rectIn(only(tile, NSImageView.self), of: tile)
                let label = rectIn(only(tile, NSTextField.self), of: tile)
                let group = (min(ink.minY, label.minY) + max(ink.maxY, label.maxY)) / 2
                precondition(abs(group - tile.frame.height / 2) < 1, "tile content is not centred")
                precondition(abs(max(ink.minY, label.minY) - min(ink.maxY, label.maxY) - 5) < 1,
                             "tile content gap must stay 5")
                guard let host = tile.superview else { preconditionFailure("tile has no superview") }
                let centre = NSPoint(x: (label.minX + label.maxX) / 2, y: (label.minY + label.maxY) / 2)
                precondition(tile.hitTest(tile.convert(centre, to: host)) === tile,
                             "tile must receive clicks on its caption")
            }
            // Optional multi-state preview: hover on the first tile, pressed look on the last one
            if ProcessInfo.processInfo.environment["DECK_STATES"] == "1" {
                tiles.first?.mouseEntered(with: NSEvent())
                (tiles.last as? NSButton)?.highlight(true)
            }
            guard let bitmap = content.bitmapImageRepForCachingDisplay(in: content.bounds) else { preconditionFailure("no bitmap") }
            content.cacheDisplay(in: content.bounds, to: bitmap)
            guard let png = bitmap.representation(using: .png, properties: [:]) else { preconditionFailure("no png") }
            try png.write(to: URL(fileURLWithPath: path))
            print("Deck preview written to \(path)")
            try previewResults(app, path)
            try previewPairing(app, path)
        }
        // What loads the station: past Verso first, a part the station did not give is left out
        let load = try JSONDecoder().decode(StationLoad.self, from: Data(#"""
        {"processes":[{"pid":1,"name":"strata","cpu_percent":214.6,"memory_bytes":1073741824,"vram_bytes":2147483648,"engine_id":"a"},
          {"pid":2,"name":"python3","cpu_percent":3.1,"memory_bytes":0,"engine_id":null,"client_of":"a"}],
         "other_clients":[{"address":"192.0.2.7","engine_id":"zz","connections":3}]}
        """#.utf8))
        let asked = try JSONDecoder().decode(ChatRequests.self, from: Data(#"""
        {"requests":[{"id":"r","created_at":"2026-12-24T10:00:00.5Z","client":"pi","images":0,"duration_ms":1500,"outcome":"error"}],"next_cursor":null}
        """#.utf8))
        let rows = deckActivityRows(load: load, requests: asked, engines: ["a": "Alpha"])
        precondition(rows.filter(\.header).map(\.title) == [L("activity.bypass"), L("activity.processes"), L("activity.requests")])
        precondition(rows[1].symbol != nil && rows[2].symbol != nil && rows.count == 8, "\(rows)")
        precondition(rows.last?.symbol == "exclamationmark.circle" && rows.last!.title.contains(" · pi · "))
        precondition(deckActivityRows(load: nil, requests: nil, engines: [:]).isEmpty)
        precondition(!activityTime("2026-12-24T10:00:00.5Z").contains("T") && activityTime("soon") == "soon")
        app.menu.removeAllItems()
        app.permissions = ["chat"]
        app.addActivity(user)
        precondition(app.menu.numberOfItems == 0, "no right to the load, no submenu")
        app.permissions = ["stats"]
        app.addActivity(user)
        precondition(app.menu.items.first?.submenu?.numberOfItems == 1)
        // A picture opens by itself, so its extension comes from the data
        let png = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 2, pixelsHigh: 2, bitsPerSample: 8, samplesPerPixel: 4,
                                   hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0,
                                   bitsPerPixel: 0)!.representation(using: .png, properties: [:])!
        precondition(pictureName("a fox.png", png) == "a fox.png")
        precondition(pictureName("../../run.command", png) == "run.command.png")
        precondition(pictureName("photo.jpg", png) == "photo.jpg.png")
        precondition(pictureName("..", png) == "picture.png" && pictureName(".hidden", png) == "hidden.png")
        precondition(pictureName("fox.png", Data("#!/bin/sh".utf8)) == nil, "a script is not a picture")
        precondition(pictureName("fox.png", png.prefix(20)) == nil, "a broken picture is not opened")
        let pictures = FileManager.default.temporaryDirectory.appendingPathComponent("deck-pictures-\(getpid())")
        try FileManager.default.createDirectory(at: pictures, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: pictures) }
        for name in ["fox.png", "fox-2.png", "fox-3.png"] {
            let file = freeFile("fox.png", in: pictures)
            precondition(file.lastPathComponent == name, "a picture must not replace another")
            try png.write(to: file, options: .withoutOverwriting)
        }
        // Another station: what was asked of the former one must not reach it. New addresses are not another station.
        let config = VersoProfile.configURL
        precondition(ProcessInfo.processInfo.environment["VERSO_CONFIG"] == config.path, "not the user's own settings")
        let token = config.deletingLastPathComponent().appendingPathComponent("token")
        try Data("t".utf8).write(to: token)
        func use(_ name: String, more: [String] = []) throws {
            let entry = { (port: Int) in ["url": "http://127.0.0.1:\(port)", "token_file": token.path, "more_urls": more] as [String: Any] }
            try JSONSerialization.data(withJSONObject: ["current": name, "profiles": ["a": entry(1), "b": entry(2)]]).write(to: config)
            _ = app.currentClient()
        }
        func shown(_ menu: NSMenu) -> [String] { menu.items.flatMap { [$0.title] + ($0.submenu.map(shown) ?? []) } }
        try use("a")
        app.state = admin
        app.busy = "Switching"
        app.switching = (toServer: true, until: Date().addingTimeInterval(60))
        app.afterSwitch = { preconditionFailure("a preset started on another station") }
        app.stationUpdating = true
        app.lastError = ("no room for the model", Date())
        app.showDone("Done")
        app.rebuild()
        let former = app.client
        try use("a", more: ["http://127.0.0.1:3"])
        precondition(app.client !== former && app.state != nil && app.switching != nil && app.stationUpdating, "the same station with one more address")
        precondition(shown(app.menu).contains("Alpha"))
        precondition(app.current(former), "a run started before the new address goes on")
        let sig = app.panelSig
        try use("b")
        precondition(!app.current(former))
        precondition(app.lastError == nil && app.snapshot.done == nil, "the error of the former station")
        app.state = admin
        precondition(app.panelSig != sig, "the tab may not confirm for another station")
        app.state = nil
        precondition(app.state == nil && app.switching == nil && app.afterSwitch == nil && app.busy == nil && !app.stationUpdating)
        precondition(!shown(app.menu).contains("Alpha"), "the engines of the former station are still in the menu")
        precondition(!app.askStation("?", "a"), "a question about the former station")
        // Private networks of the station: an address one of them gave goes with it when it is turned off, and only that one
        func net(_ id: String, _ addresses: [String], hint: String? = nil) -> VersoMe.Network {
            VersoMe.Network(network_id: id, title: id, addresses: addresses, hint: hint)
        }
        func text(_ value: Any?) -> String {
            String(decoding: (try? JSONSerialization.data(withJSONObject: [value ?? NSNull()], options: [.sortedKeys])) ?? Data(),
                   as: UTF8.self)
        }
        let here = "http://127.0.0.1:1", tail = "http://10.0.0.9:8443"
        let elsewhere = "http://10.1.0.2:8443", typed = "http://192.0.2.5:8443"
        let settings: [String: Any] = ["url": here, "more_urls": [tail, elsewhere, typed], "fingerprint": "sha256:k",
                                       "token_file": token.path, "kept_key": 7,
                                       "networks": [["network_id": "tail", "title": "tail", "addresses": [tail]],
                                                    ["network_id": "vpn", "title": "vpn", "addresses": [elsewhere]],
                                                    ["network_id": "off", "title": "off", "addresses": [here]]]]
        // An older station tells nothing of the networks: it learns addresses and forgets nothing
        let quiet = VersoProfile.learned(settings, ["http://192.0.2.6:8443"], networks: nil)!
        precondition(quiet["more_urls"] as? [String] == [tail, elsewhere, typed, "http://192.0.2.6:8443"], text(quiet["more_urls"]))
        precondition(text(quiet["networks"]) == text(settings["networks"]), text(quiet["networks"]))
        // A network on but down for a while keeps what it gave: with the typed one, and beside `url`
        let turned = VersoProfile.learned(settings, [], networks: [net("tail", [tail], hint: "Turn on Tailscale"), net("vpn", [])])!
        precondition(turned["more_urls"] as? [String] == [tail, elsewhere, typed], text(turned["more_urls"]))
        precondition(text(turned["networks"]) == text([["network_id": "tail", "title": "tail", "addresses": [tail]],
                                                      ["network_id": "vpn", "title": "vpn", "addresses": [elsewhere]]]),
                     text(turned["networks"]))
        precondition(!text(turned["networks"]).contains("hint"), "a hint is in the language of whoever asked")
        precondition(turned["kept_key"] as? Int == 7 && turned["token_file"] as? String == token.path
                     && turned["fingerprint"] as? String == "sha256:k", "the keys of the CLI stay as they are")
        // A network the answer does not name at all is off: the address it gave goes, the typed one stays
        let dropped = VersoProfile.learned(settings, [], networks: [net("tail", [tail])])!
        precondition(dropped["more_urls"] as? [String] == [tail, typed], text(dropped["more_urls"]))
        precondition(text(dropped["networks"]) == text([["network_id": "tail", "title": "tail", "addresses": [tail]]]),
                     text(dropped["networks"]))
        // An address no network claimed is the user's own; one the station still gives stays; `url` names the profile
        let mine = VersoProfile.learned(settings, [elsewhere, typed], networks: [net("tail", [tail])])!
        precondition(mine["more_urls"] as? [String] == [tail, elsewhere, typed], text(mine["more_urls"]))
        let first: [String: Any] = ["url": here, "more_urls": [here],
                                   "networks": [["network_id": "off", "title": "Off", "addresses": [here]]]]
        precondition(VersoProfile.learned(first, [], networks: [net("tail", [tail])])?["more_urls"] as? [String] == [here])
        // An answer that adds one address and drops another: both at once, in one profile
        let swapped = VersoProfile.learned(settings, ["http://192.0.2.7:8443"],
                                           networks: [net("tail", [tail]), net("off", [here])])!
        precondition(swapped["more_urls"] as? [String] == [tail, typed, "http://192.0.2.7:8443"], text(swapped["more_urls"]))
        // Each entry begins from the one saved: the hint of the CLI and a key Deck does not know survive
        var hinted = settings
        hinted["networks"] = [["network_id": "tail", "title": "tail", "addresses": [tail],
                               "hint": "Turn on Tailscale", "kept_key": 1]]
        precondition(VersoProfile.learned(hinted, [], networks: [net("tail", [tail], hint: "En français")]) == nil,
                     "an answer that says nothing new leaves the entry alone, hint and all")
        let keptHint = VersoProfile.learned(hinted, [], networks: [net("tail", [tail]), net("off", [here])])!
        precondition(text(keptHint["networks"]) == text([["network_id": "tail", "title": "tail", "addresses": [tail],
                                                          "hint": "Turn on Tailscale", "kept_key": 1],
                                                         ["network_id": "off", "title": "off", "addresses": [here]]]),
                     text(keptHint["networks"]))
        // Nothing new in the answer: the file the CLI shares is left alone
        precondition(VersoProfile.learned(settings, [], networks: [net("tail", [tail]), net("vpn", [elsewhere]),
                                                                   net("off", [here])]) == nil)
        // The hints of the last answer, by profile, and what is shown when no address answers
        VersoProfile.remember([net("tail", [], hint: "Turn on Tailscale here")], for: "b")
        precondition(VersoProfile.unreachable("no answer", for: "b") == "no answer\nTurn on Tailscale here")
        VersoProfile.remember([], for: "b")
        precondition(VersoProfile.unreachable("no answer", for: "b") == "no answer" && VersoProfile.hints(for: "b").isEmpty)
        VersoProfile.remember([net("tail", [])], for: "b")
        precondition(VersoProfile.hints(for: "b").isEmpty, "a network without a hint says nothing")
        VersoProfile.remember(nil, for: "b")
        precondition(VersoProfile.hints(for: "b").isEmpty, "an answer without the field leaves them")
        // The shared file: written only when something changed
        let settingsBefore = try String(contentsOf: config, encoding: .utf8)
        let taught = VersoProfile.learn(["http://127.0.0.1:9"], networks: nil, for: "b")
        precondition(taught.added == ["http://127.0.0.1:9"] && taught.forgotten.isEmpty, text(taught.added))
        let settingsAfter = try String(contentsOf: config, encoding: .utf8)
        precondition(settingsAfter != settingsBefore && settingsAfter.contains("127.0.0.1:9"), settingsAfter)
        precondition(VersoProfile.learn(["http://127.0.0.1:9"], networks: nil, for: "b").added.isEmpty)
        let unchanged = try String(contentsOf: config, encoding: .utf8)
        precondition(unchanged == settingsAfter, "an unchanged profile is not written")
        // (the texts are not in this program: L gives their keys, without the arguments)
        // The top of the menu: what waits for the user, the last failure, the station, its tasks, the chat model
        func runs(_ json: String) throws -> [VersoRun] { try JSONDecoder().decode([VersoRun].self, from: Data(json.utf8)) }
        let unfinished = try runs(#"""
        [{"run_id":"w","tool_id":"new/thing","status":"queued","wait_reason":"engine_switch_needed","wait_summary":"Another engine runs"},
         {"run_id":"r","tool_id":"x/y","status":"running","progress":{"value":0.4}},
         {"run_id":"p1","tool_id":"x/y","pipeline_id":"P","status":"queued","wait_reason":"engine_switch_needed"},
         {"run_id":"p2","tool_id":"x/y","pipeline_id":"P","status":"queued","wait_reason":"engine_switch_needed"},
         {"run_id":"q","tool_id":"x/y","status":"queued","wait_reason":"station_busy"}]
        """#)
        app.catalog = [VersoTool(["tool_id": "new/thing", "available": true, "title": "Sample"])!]
        app.pipelines = try JSONDecoder().decode([VersoPipeline].self, from: Data(#"[{"pipeline_id":"P","name":"Clip","status":"running"}]"#.utf8))
        app.lastError = (String(repeating: "long ", count: 30), Date())
        for state in [namedState, PCState(station: named, permissions: [])] {
            app.state = state
            app.runsChanged(.now(unfinished), from: app.client!)
            let top = app.menu.items.prefix { $0.view == nil }.map(\.title)
            let may = state.canControl
            precondition(top.count == 4 && top[0] == (may ? L("deck.waits", "Sample") : "Sample · " + L("deck.waitsForConsent")), "\(top)")
            precondition(top[1] == (may ? L("deck.waits", "Clip · x/y") : "Clip · x/y · " + L("deck.waitsForConsent")), "\(top)")
            precondition(top[2] == L("deck.lastError", "") && app.menu.items[2].toolTip == app.lastError?.text, "\(top)")
            let offers = app.menu.items[0].submenu!.items.filter(\.isEnabled).map(\.title)
            precondition(offers == (may ? [L("deck.pipeline.allow")] : []) + [L("deck.cancel")], "\(offers)")
            let after = app.menu.items.drop { $0.view == nil }.dropFirst().prefix(2).map(\.title)
            precondition(after == ["x/y · 40%", "x/y · " + L("deck.queued")], "\(after)")
            precondition(app.chatItem?.title == L("menu.chat"))
        }
        // While the menu is open its rows keep their places and only say what is new; closed, it is built again
        let row = app.menu.items.first { $0.title == "x/y · 40%" }!, places = app.menu.items
        app.menuWillOpen(app.menu)
        precondition(app.menu.items != places)
        let open = app.menu.items, live = open.first { $0.title == row.title }!
        app.runsChanged(.changed(try runs(#"[{"run_id":"r","tool_id":"x/y","status":"running","progress":{"value":0.7}}]"#)[0]), from: app.client!)
        precondition(app.menu.items == open && live.title == "x/y · 70%", live.title)
        app.runsChanged(.changed(try runs(#"[{"run_id":"r","tool_id":"x/y","status":"succeeded"}]"#)[0]), from: app.client!)
        precondition(app.menu.items == open && live.title == "x/y · " + L("deck.succeeded"), live.title)
        app.menuDidClose(app.menu)
        app.rebuild()
        precondition(!shown(app.menu).contains(live.title), "a finished run stays in the menu")
        // The chat model stopped: the button starts the preset it ran with
        app.state = try PCState(station: JSONDecoder().decode(Station.self, from: Data(#"""
        {"controllable":true,"engines":[{"engine_id":"m","title":"Chat model","kind":"chat","state":"stopped",
          "presets":[{"preset_id":"short","title":"Short"},{"preset_id":"long","title":"Long · 256k"}]}]}
        """#.utf8)), permissions: ["station.control"])
        app.rebuild()
        precondition(app.lastPreset == "long" && app.chatItem?.title == L("deck.chatStart", "Long · 256k"), app.chatItem?.title ?? "")
        UserDefaults.standard.removeObject(forKey: "lastPreset.b.m")
        precondition(app.lastPreset == "short", "a preset that is gone, or none yet: the first one")
        app.startingPreset = "short"
        app.rebuild()
        precondition(app.chatItem?.title == L("deck.chatStarting", "Short"))
        app.startingPreset = nil
        app.activeRuns = []
        app.lastError = nil
        app.pipelines = []
        // The tab draws without the right to control the station, and names what it refuses
        func ask(_ a: String, _ p: String = "") -> (Int, String) {
            let (code, body, _) = app.handle(path: "/do", query: ["a": a, "p": p])
            return (code, String(decoding: body, as: UTF8.self))
        }
        app.state = user
        app.drawTool = "new/thing"
        precondition(ask("stopChat") == (403, "read only"))
        precondition(ask("img", String(repeating: "x", count: AppDelegate.panelPromptLimit + 1)) == (400, "long prompt"))
        precondition(ask("trash", "gone") == (409, "stale") && ask("open", "0") == (409, "stale"))
        precondition(app.handle(path: "/img", query: ["k": "gone"]).0 == 404)
        app.drawTool = nil
        app.state = nil
        // A question that comes from the main queue waits in the run loop: the queue goes on under it
        var served = false, waited = false
        DispatchQueue.main.async {
            onRunLoop {
                DispatchQueue.main.async { served = true }
                let until = Date().addingTimeInterval(2)
                let tick = Timer(timeInterval: 0.05, repeats: true) { _ in }
                RunLoop.main.add(tick, forMode: .modalPanel)
                while !served, Date() < until { RunLoop.main.run(mode: .modalPanel, before: until) }
                tick.invalidate()
                waited = true
            }
        }
        let until = Date().addingTimeInterval(5)
        let tick = Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { _ in }
        while !waited, Date() < until { RunLoop.main.run(mode: .default, before: until) }
        tick.invalidate()
        precondition(served && waited, "the main queue stands still under a question")
        // Integration switches: off by default, requirements follow their dependents both ways
        let suiteName = "deck-check-\(getpid())"
        let suite = UserDefaults(suiteName: suiteName)!
        suite.removePersistentDomain(forName: suiteName)
        let base = FakeIntegration("base")
        let agent = FakeIntegration("agent", requires: ["base"])
        let watcher = FakeIntegration("watcher")
        // an agent switched on with no model running says what it waits for, and stops saying it when switched off
        let waits = AgentConfigIntegration(id: "pi", home: "~/.pi/agent")
        app.state = PCState(problem: "no answer")
        precondition(app.state?.chatRunning == false && waits.note == nil)
        waits.stationChanged(app, app.state!)
        precondition(waits.note != nil && waits.problem == nil)
        app.state = nil
        let ints = Integrations([base, agent, watcher], defaults: suite)
        precondition(!ints.isOn("base") && !ints.isOn("agent"), "integrations start off")
        ints.set("watcher", on: true, app)
        precondition(watcher.changed == 0, "a switch is not reported to the one switched")
        ints.set("agent", on: true, app)
        precondition(ints.isOn("base") && ints.isOn("agent"), "requirements must switch on with it")
        precondition(base.started == 1 && agent.started == 1, "each integration starts once")
        ints.set("agent", on: true, app)
        precondition(base.started == 1 && agent.started == 1, "an already-on switch must do nothing")
        precondition(watcher.changed == 1, "those on must be told about the switch")
        ints.set("base", on: false, app)
        precondition(!ints.isOn("base") && !ints.isOn("agent"), "a requirement going off switches dependents off")
        precondition(base.stopped == 1 && agent.stopped == 1, "each integration stops once")
        precondition(watcher.changed == 2, "those on must be told about every switch")
        precondition(ints.isOn("watcher"), "a switch without requirements stays on")
        ints.profileChanged(app)
        suite.removePersistentDomain(forName: suiteName)
        print("Deck menu checks passed")
    }
}

private func finished(_ json: String) throws -> (run: VersoRun, json: [String: Any]) {
    let data = Data(json.utf8)
    return (try JSONDecoder().decode(VersoRun.self, from: data), try JSONSerialization.jsonObject(with: data) as! [String: Any])
}

private let transcript = #"""
{"run_id":"run_1","tool_id":"verso/transcribe","status":"succeeded","finished_at":"2026-12-24T10:00:05.5Z",
 "input":{"audio":{"upload_id":"u"},"language":"en"},"result":{"language":"en","words":128,"clean":true,"path":""},
 "artifacts":[{"artifact_id":"a","name":"interview.srt","media_type":"application/x-subrip","size":5210},
              {"artifact_id":"b","name":"interview.mp3","media_type":"audio/mpeg","size":4210000}]}
"""#
private let pages = #"""
{"run_id":"run_2","tool_id":"verso/web-read","status":"succeeded","finished_at":"2026-12-24T10:00:00Z",
 "input":{"urls":["https://example.org/a"],"question":"How does a heat pump work?"},
 "result":{"pages":[{"text":"A heat pump moves heat from a cold place to a warm one.","url":"https://example.org/a","title":"Heat pumps"}],"count":1}}
"""#
private let broken = #"""
{"run_id":"run_3","tool_id":"verso/transcribe","status":"failed","finished_at":"2026-12-24T10:00:00Z","input":{},
 "error":{"code":"tool_failed","message":"exit status 1: moov atom not found","summary":"The tool could not read the file"}}
"""#
private let transcribe = VersoTool(["tool_id": "verso/transcribe", "available": true, "title": "Transcribe",
                                    "output_schema": ["result": ["language": "Language", "words": "Words"]]])!

/// The result window: what of a run is a fact, what is the text, and what only the details show.
@MainActor private func resultChecks(_ app: AppDelegate) throws {
    var (run, json) = try finished(transcript)
    let speech = DeckResult(run: run, json: json, tool: transcribe)
    precondition(speech.title == "Transcribe" && speech.hadFiles && speech.text == nil && speech.textFile?.artifact_id == "a")
    precondition(speech.facts.map(\.name) == ["clean", "Language", "Words"], "\(speech.facts)")
    precondition(speech.facts.map(\.value) == [L("result.yes"), "en", "128"], "\(speech.facts)")
    (run, json) = try finished(pages)
    precondition(run.input?.text == "How does a heat pump work?")
    let read = DeckResult(run: run, json: json, tool: nil)
    precondition(!read.hadFiles && read.text?.hasPrefix("Heat pumps\nhttps://example.org/a\nA heat pump") == true, read.text ?? "no text")
    (run, json) = try finished(broken)
    let failure = DeckResult(run: run, json: json, tool: transcribe)
    precondition(failure.text == nil && failure.details.contains("moov atom") && failure.run.error?.shown.contains("moov") == false)
    for name in ["a.png", "a.mp3", "a.mp4", "a.pdf", "a.txt"] { precondition(DeckResult.opens(name), name) }
    for name in ["a.command", "a.sh", "a.app", "a.html", "a.svg", "a.py", "a.webloc", "a.terminal", "a"] { precondition(!DeckResult.opens(name), name) }
    precondition(DeckResult.fileName("../../.zshrc") == "zshrc" && DeckResult.fileName("..") == "file")
    // a saved file takes the place of the one there and leaves nothing beside it
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent("deck-check-" + UUID().uuidString)
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: folder) }
    let (got, place) = (folder.appendingPathComponent("got"), folder.appendingPathComponent("a.mp4"))
    try Data("new".utf8).write(to: got)
    try Data("old".utf8).write(to: place)
    let done = DispatchSemaphore(value: 0)
    Task.detached { try? await DeckResult.put(got, at: place); done.signal() }
    done.wait()
    precondition((try? String(contentsOf: place, encoding: .utf8)) == "new")
    precondition((try? FileManager.default.contentsOfDirectory(atPath: folder.path)) == ["a.mp4"])
    // The menu: a run with a file, the agents' ones apart unless they were started here
    app.menu.removeAllItems()
    app.recentRuns = []
    for text in [transcript, pages, broken] { app.remember(try finished(text).run) }
    app.remember(try finished(transcript).run)
    precondition(app.recentRuns.map(\.run_id) == ["run_1", "run_3", "run_2"], "a run is listed once")
    app.ownRuns = ["run_3"]
    app.addRecent(app.client!)
    let list = app.menu.items.first!.submenu!
    precondition(list.items.count == 4 && list.items[0].title.hasPrefix("interview.srt · "), "\(list.items.map(\.title))")
    precondition(list.items[1].title.contains(L("deck.failed")) && list.items[3].submenu?.items.count == 1)
    app.recentRuns = []
    app.ownRuns = []
    app.menu.removeAllItems()
}

/// What this device may not do is named, and only that: not "you may only look".
@MainActor private func rightsChecks(_ app: AppDelegate, _ state: PCState) {
    let client = ["chat", "runs.all", "stats", "tools.run:*"]
    func missing(_ list: [String]?, _ controllable: Bool = true) -> [String] {
        DeckRights.missing(list, controllable: controllable).map(\.permission)
    }
    precondition(missing(client) == ["station.control"] && missing(client, false).isEmpty && missing(nil).isEmpty)
    precondition(missing(["tools.run:media/*", "station.control"]) == ["chat", "stats", "runs.all"])
    precondition(DeckRights.command(["chat", "stats"], device: "dev_1") == "verso devices edit dev_1 --allow chat --allow stats")
    precondition(DeckRights.command(["chat"], device: "x; reboot").hasPrefix("verso devices edit DEVICE_ID "))
    precondition(DeckRights.command(["chat"], device: "-x").hasPrefix("verso devices edit DEVICE_ID "))
    app.menu.removeAllItems()
    for (list, rows) in [(client, 1), (client + ["station.control"], 0)] {
        app.permissions = list
        app.addRights(state)
        precondition(app.menu.numberOfItems == rows)
        app.menu.removeAllItems()
    }
    app.permissions = nil
    // the window: a wrong link is told under the field, and typing takes the words away
    let model = DeckPairModel(app)
    model.link = "123456"
    model.pair()
    precondition(model.problem == L("pair.badLink") && !model.pairing)
    model.link = "1234567"
    precondition(model.problem == nil && !model.command.contains("station.control"))
    model.control = true
    precondition(model.command == "verso devices pair mac --role client --allow station.control")
}

@MainActor private func previewPairing(_ app: AppDelegate, _ path: String) throws {
    for name in ["empty", "wrong"] {
        let model = DeckPairModel(app)
        model.link = ""
        if name == "wrong" { model.control = true; model.link = "7K2M-9QXD"; model.pair() }
        try draw(DeckPairView(model: model), NSSize(width: 460, height: 0), path.replacingOccurrences(of: ".png", with: "-pair-\(name).png"))
    }
}

/// A picture of a view off the screen; no height — as tall as it wants to be.
@MainActor private func draw<Content: View>(_ content: Content, _ size: NSSize, _ path: String) throws {
    let view = NSHostingView(rootView: content.background(Color(nsColor: .windowBackgroundColor)))
    let height = size.height > 0 ? size.height : view.fittingSize.height
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: size.width, height: height), styleMask: .borderless, backing: .buffered, defer: true)
    window.appearance = NSAppearance(named: .aqua)
    window.contentView = view
    view.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date().addingTimeInterval(0.3))
    guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { preconditionFailure("no bitmap") }
    view.cacheDisplay(in: view.bounds, to: bitmap)
    try bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: path))
}

@MainActor private func previewResults(_ app: AppDelegate, _ path: String) throws {
    for (name, text) in [("files", transcript), ("text", pages), ("error", broken)] {
        let (run, json) = try finished(text)
        let model = DeckResultModel(app, DeckResult(run: run, json: json, tool: name == "text" ? nil : transcribe), app.client!)
        if name == "files" { model.result.text = "1\n00:00:00,000 --> 00:00:02,400\nGood evening, and thank you for coming." }
        try draw(DeckResultView(model: model), NSSize(width: 520, height: 480), path.replacingOccurrences(of: ".png", with: "-\(name).png"))
    }
}
