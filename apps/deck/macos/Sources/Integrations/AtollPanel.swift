// The server side of the Atoll tab (Resources/atoll-panel.*): the page, its state and its commands. LocalServer listens
// and checks the token; dev/panel-mock.py answers the same way.
import AppKit

extension AppDelegate {
    func handle(path: String, query: [String: String]) -> (Int, Data, String?) {
        switch path {
        case "/img":
            guard let path = imagePath(query["k"]), let data = thumbnail(path) else { return (404, Data(), nil) }
            return (200, data, "image/jpeg")
        case "/css":
            guard let url = Bundle.main.url(forResource: "atoll-panel", withExtension: "css"), let css = try? Data(contentsOf: url)
            else { return (404, Data(), nil) }
            return (200, css, "text/css; charset=utf-8")
        case "/js":
            // the tab's script lives apart from the page: Atoll accepts at most 20 000 bytes of HTML
            guard let url = Bundle.main.url(forResource: "atoll-panel", withExtension: "js"), let js = try? Data(contentsOf: url)
            else { return (404, Data(), nil) }
            return (200, js, "text/javascript; charset=utf-8")
        case "/i18n":
            return (200, (try? JSONSerialization.data(withJSONObject: panelStrings())) ?? Data("{}".utf8), nil)
        case "/state":
            lastPanelPoll = Date()
            var j: [String: Any] = ["checked": state != nil, "refreshing": refreshing, "busy": busy ?? NSNull(), "palette": Palette.current.rawValue,
                                    "presets": (state?.presets ?? []).map { ["key": $0.key, "title": $0.title, "serverOnly": $0.serverOnly] }]
            if let s = state {
                j["reachable"] = s.reachable; j["chatOn"] = s.chatRunning; j["preset"] = s.preset ?? NSNull(); j["presetTitle"] = s.presetTitle ?? NSNull()
                j["imgOn"] = s.imagesOn; j["server"] = s.server; j["modes"] = s.hasModes
                // the engines by the station's names; no title — the station has no such engine
                if let e = s.chat { j["chatTitle"] = e.title; j["chatStop"] = e.stop_confirm.map(afterQuestion) ?? NSNull() }
                if let e = s.images { j["imgTitle"] = e.title }
                // the station's own reason it refuses changes (the task queue): the tab locks the services with it
                if let b = s.busy { j["queue"] = b }
                if !s.gpuOthers.isEmpty { j["others"] = s.gpuOthers.joined(separator: ", ") }
                if let sp = s.speed {
                    var d: [String: Any] = ["tps": sp.tokens_per_second, "tokens": sp.tokens]
                    if let p = sp.prompt_tokens { d["prompt"] = p }
                    if let r = sp.read_tokens, let rt = sp.read_tokens_per_second { d["read"] = r; d["readTps"] = rt }
                    j["speed"] = d
                }
                if !s.canControl { j["readOnly"] = true }
                if let p = s.imagesPreset { j["imgPreset"] = p }
                j["imgPresets"] = s.imagesPresets.map { ["key": $0.key, "title": $0.title] }
            }
            if let st = stats { j["stats"] = st.json }
            if !history.isEmpty {
                j["hist"] = ["gpu": history.map { $0.gpu }, "vram": history.map { Int($0.vramFraction * 100) },
                             "cpu": history.map { $0.cpu },
                             "ram": history.map { $0.memTotal > 0 ? Int($0.memUsed / $0.memTotal * 100) : 0 }]
            }
            if let since = busySince { j["busySince"] = since.timeIntervalSince1970 * 1000 }
            if let p = startingPreset ?? state?.startingPreset { j["starting"] = p }
            if let p = lastPreset { j["last"] = p }
            j["sig"] = panelSig
            if let sw = switching { j["switching"] = sw.toServer ? "server" : "desktop" }
            if let p = state?.problem, state?.reachable != true { j["problem"] = p }
            if let e = lastError, Date().timeIntervalSince(e.at) < 300 { j["error"] = e.text }
            if drawTool?.isEmpty == false { j["draw"] = true; j["drawMax"] = Self.panelPromptLimit }
            j["images"] = images.prefix(4).map { ["key": imageKey($0.path), "prompt": $0.prompt] }
            return (200, (try? JSONSerialization.data(withJSONObject: j)) ?? Data(), nil)
        case "/do":
            let p = query["p"]?.trimmingCharacters(in: .whitespacesAndNewlines)
            // the tab may not have noticed the queue yet: the station would refuse anyway (busy), so do not even try
            if state?.queueRunning == true, ["startChat", "serverStartChat", "ui", "stop", "stopChat", "img", "poweroff"].contains(query["a"] ?? "") {
                return (409, Data("queue running".utf8), nil)
            }
            // A command that changes the PC: refuse a second one while one runs (a double click) and refuse it when the
            // state differs from what the tab confirmed (expect = the "sig" it saw): the tab asks again with the new state
            if Self.panelChanging.contains(query["a"] ?? "") {
                if busy != nil || switching != nil { return (409, Data("busy".utf8), nil) }
                // this device may not control the station (a client token): the tab hides these buttons anyway
                if query["a"] != "img" && state?.canControl != true { return (403, Data("read only".utf8), nil) }
                if query["a"] == "img" && drawTool?.isEmpty != false { return (404, Data("no drawing tool".utf8), nil) }
                if let e = query["expect"], e != panelSig { return (409, Data("changed".utf8), nil) }
            }
            switch query["a"] ?? "" {
            case "startChat":
                if let p, !p.isEmpty {
                    guard state?.presets.contains(where: { $0.key == p }) == true else { return (400, Data("bad preset".utf8), nil) }
                    startChat(p)
                } else { startChat() }
            case "serverStartChat":
                guard let p, state?.presets.contains(where: { $0.key == p && $0.serverOnly }) == true else { return (400, Data("bad preset".utf8), nil) }
                serverThenStartChat(p)
            case "ui":
                if let p, !p.isEmpty {
                    guard state?.imagesPresets.contains(where: { $0.key == p }) == true else { return (400, Data("bad preset".utf8), nil) }
                    openImages(p)
                } else { openImages() }
            case "stop": stopAll()
            case "stopChat": if let e = state?.chat { stopEngine(e) }
            case "free": freeResources()
            case "poweroff": powerOff()   // the tab confirms with a second tap
            case "img":
                guard let p, !p.isEmpty else { return (400, Data("empty prompt".utf8), nil) }
                guard p.count <= Self.panelPromptLimit else { return (400, Data("long prompt".utf8), nil) }
                draw(p)
            case "server": switchMode(toServer: true)
            case "desktop": switchMode(toServer: false)
            case "cancelSwitch": cancelSwitch()
            case "ssh": openTerminal()
            case "folder": openFolder()
            case "menu": onRunLoop { self.popUpMenu(fromSurface: true) }
            case "chat": openChat()
            case "open":
                guard let path = imagePath(p) else { return (409, Data("stale".utf8), nil) }
                NSWorkspace.shared.open(URL(fileURLWithPath: path))
            case "trash":
                guard let path = imagePath(p) else { return (409, Data("stale".utf8), nil) }
                trashImage(path)
            case "dismiss": lastError = nil
            case "refresh": refresh(); refreshStats()
            default: return (400, Data("unknown action".utf8), nil)
            }
            return (200, Data("{\"ok\":true}".utf8), nil)
        default:
            return (404, Data(), nil)
        }
    }

    /// A description from the tab comes in the address of a request: with 2000 letters of any alphabet it still fits
    /// what LocalServer reads.
    static let panelPromptLimit = 2000

    static let panelChanging: Set<String> = ["startChat", "serverStartChat", "ui", "stop", "stopChat", "free", "poweroff", "img", "server", "desktop"]

    /// What runs, as the tab saw it: chat preset | images preset | mode | which station. The tab sends it back as `expect`.
    var panelSig: String {
        guard let s = state, s.reachable else { return "-" }
        return "chat=\(s.chatRunning ? s.preset ?? "?" : "")|img=\(s.imagesOn ? s.imagesPreset ?? "*" : "")|mode=\(s.server ? "s" : "d")|at=\(UInt(bitPattern: profile?.station.hashValue ?? 0))"
    }

    func panelHTML() -> String {
        let url = Bundle.main.url(forResource: "atoll-panel", withExtension: "html")
        let tpl = url.flatMap { try? String(contentsOf: $0, encoding: .utf8) } ?? "<p>\(L("atoll.panelMissing"))</p>"
        let html = Self.minify(tpl).replacingOccurrences(of: "__BASE__", with: "http://127.0.0.1:\(server.port)")
            .replacingOccurrences(of: "__LANG__", with: uiLanguage)
            .replacingOccurrences(of: "__TOKEN__", with: server.token)
            .replacingOccurrences(of: "__PALETTE__", with: Palette.current.rawValue)
        // Atoll rejects a page over 20,000 bytes — then its fallback tab shows instead of the buttons
        if html.utf8.count > 20_000 { NSLog("Verso: atoll-panel.html \(html.utf8.count) bytes > 20000 — Atoll will not accept it") }
        return html
    }

    /// Strips comments and indentation from the page: with translations (Cyrillic is 2 bytes per letter) it would
    /// not fit Atoll's limit otherwise. Hence in atoll-panel.html: `//` comments only on their own line, `/*` only in CSS.
    static func minify(_ s: String) -> String {
        var s = s
        for (pattern, opts) in [("<!--.*?-->", NSRegularExpression.Options.dotMatchesLineSeparators),
                                ("/\\*.*?\\*/", .dotMatchesLineSeparators),
                                ("^[ \\t]*//[^\\n]*\\n", .anchorsMatchLines),
                                ("^[ \\t]+", .anchorsMatchLines)] {
            let re = try! NSRegularExpression(pattern: pattern, options: opts)
            s = re.stringByReplacingMatches(in: s, range: NSRange(s.startIndex..., in: s), withTemplate: "")
        }
        return s
    }
}
