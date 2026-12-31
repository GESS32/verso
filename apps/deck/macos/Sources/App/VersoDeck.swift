// Verso — Mac menu bar app: the station's engines (chat, images…), its load and controls, and, if Atoll runs, a status
// on the notch and a tab with buttons (AtollBridge.swift). Everything goes through the Verso API (Verso.swift), except
// a terminal on the station and the web pages of the chat and image engines: those go over SSH (StationSSH.swift).
// Build and install: apps/deck/macos/build-app.sh
import AppKit
import ImageIO
import ServiceManagement
import UniformTypeIdentifiers

let home = FileManager.default.homeDirectoryForCurrentUser.path
let outDir = home + "/Downloads/Verso"

/// What the app shows about the station, from `GET /api/v1/station` and `/me`. The menu and the Atoll tab know two
/// kinds of engines — the chat (`chat`) and image generation (`images`) — and the actions of the station driver
/// (`mode.server`, `mode.desktop`, `free`, `poweroff`); other engines appear in the menu as they are.
struct PCState {
    var reachable = false
    var problem: String?                     // why the station is not shown: not configured, unreachable, wrong token
    var configured = true
    var station: Station?
    var mayControl = false                   // this device has station.control
    var canControl = false                   // the driver is set up and this device has station.control
    var chat: Station.Engine? { station?.engine(kind: "chat") }
    var images: Station.Engine? { station?.engine(kind: "images") }
    var chatRunning: Bool { chat?.running ?? false }
    var preset: String? { chat?.on == true ? chat?.preset : nil }
    var startingPreset: String? { chat?.starting == true ? chat?.preset : nil }
    var imagesOn: Bool { images?.on ?? false }
    var imagesPreset: String? { imagesOn ? images?.preset : nil }
    var server = false
    /// serverOnly — the preset starts only in server mode (with the desktop the VRAM is not enough)
    var presets: [(key: String, title: String, detail: String?, serverOnly: Bool)] {
        (chat?.presets ?? []).map { ($0.preset_id, $0.title, $0.detail, $0.requires_mode == "mode.server") }
    }
    /// No engine of the station runs, yet GPU memory is taken: by whom
    var gpuOthers: [String] { station?.gpu_others ?? [] }
    var speed: Station.Speed? { chatRunning ? chat?.speed : nil }
    var imagesPresets: [(key: String, title: String)] {
        (images?.presets ?? []).map { ($0.preset_id, $0.title) }
    }
    /// The station refuses changes for now (the task queue holds the GPU): its own explanation
    var busy: String? { station?.busy }
    var queueRunning: Bool { busy != nil }
    var presetTitle: String? { preset.map { p in presets.first { $0.key == p }?.title ?? p } }
    /// The chat engine and its preset, both named by the station
    var chatLabel: String { [chat?.title, presetTitle].compactMap { $0 }.joined(separator: " · ") }
    /// The station can switch between a desktop and a server mode
    var hasModes: Bool { station?.action("mode.server") != nil && station?.action("mode.desktop") != nil }

    init() {}
    init(problem: String, configured: Bool = true) {
        self.init()
        self.problem = problem
        self.configured = configured
    }
    init(station s: Station, permissions: [String]?) {
        reachable = true
        station = s
        // a token without /me (an old server) is treated as allowed: the station itself refuses what is not
        mayControl = permissions?.contains("station.control") ?? true
        canControl = s.controllable && mayControl
        server = s.action("mode.server")?.active ?? false
    }
}

/// Station load from `GET /api/v1/stats`: bytes, °C, W; a missing sensor is null
struct PCStats: Equatable {
    var gpu = 0, cpu = 0
    var vramUsed = 0.0, vramTotal = 0.0     // GB
    var memUsed = 0.0, memTotal = 0.0       // GB
    var swapUsed = 0.0                      // GB
    var gpuTemp = 0, cpuTemp = 0            // °C
    var gpuPower = 0                        // W
    var cpuPower: Int?                      // W; nil — the station does not measure it
    var absent: Set<String> = []            // readings the station did not report: the tab shows "–", not 0

    init?(json data: Data) {
        // Every reading is optional (a station without a GPU has no vram): a missing one is "–", not the whole block gone
        guard let j = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
        func num(_ k: String) -> Double { (j[k] as? NSNumber)?.doubleValue ?? 0 }
        gpu = Int(num("gpu_busy")); cpu = Int(num("cpu"))
        vramUsed = num("vram") / 1_073_741_824; vramTotal = num("vram_total") / 1_073_741_824
        memUsed = num("ram") / 1_073_741_824; memTotal = num("ram_total") / 1_073_741_824
        swapUsed = num("swap") / 1_073_741_824
        gpuTemp = Int(num("gpu_temp")); cpuTemp = Int(num("cpu_temp"))
        gpuPower = Int(num("gpu_w").rounded())
        cpuPower = (j["cpu_w"] as? NSNumber).map { Int($0.doubleValue.rounded()) }
        absent = Set(["gpu_busy", "cpu", "gpu_temp", "cpu_temp", "gpu_w", "vram", "vram_total", "ram", "ram_total"]
            .filter { !(j[$0] is NSNumber) })
    }

    var vramFraction: Double { vramTotal > 0 ? vramUsed / vramTotal : 0 }
    var gpuLine: String { L("stats.gpuLine", gpu, vramUsed, vramTotal, gpuTemp, gpuPower) }
    var cpuLine: String {
        cpuPower.map { L("stats.cpuLine", cpu, cpuTemp, $0, memUsed, memTotal) } ?? L("stats.cpuLineNoW", cpu, cpuTemp, memUsed, memTotal)
    }

    var json: [String: Any] {
        func v(_ key: String, _ x: Any) -> Any { absent.contains(key) ? NSNull() : x }
        return ["gpu": v("gpu_busy", gpu), "cpu": v("cpu", cpu), "vramUsed": v("vram", vramUsed), "vramTotal": v("vram_total", vramTotal),
                "memUsed": v("ram", memUsed), "memTotal": v("ram_total", memTotal), "gpuTemp": v("gpu_temp", gpuTemp),
                "cpuTemp": v("cpu_temp", cpuTemp), "gpuPower": v("gpu_w", gpuPower), "cpuPower": cpuPower ?? NSNull(), "swapUsed": swapUsed]
    }
}

/// A scaled-down JPEG copy of the image.
func jpeg(_ path: String, height h: CGFloat, quality: Double = 0.8) -> Data? {
    guard let img = NSImage(contentsOfFile: path), img.size.height > 0 else { return nil }
    let w = max(1, (img.size.width / img.size.height * h).rounded())
    guard let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(w), pixelsHigh: Int(h), bitsPerSample: 8,
                                     samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                                     bytesPerRow: 0, bitsPerPixel: 0) else { return nil }
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    img.draw(in: NSRect(x: 0, y: 0, width: w, height: h))
    NSGraphicsContext.restoreGraphicsState()
    return rep.representation(using: .jpeg, properties: [.compressionFactor: quality])
}

/// The file name for a picture from the station; nil — the data is not a picture. The file opens by itself, and what
/// opens it goes by the extension: that comes from the data, not from the station's word.
func pictureName(_ name: String, _ data: Data) -> String? {
    guard let source = CGImageSourceCreateWithData(data as CFData, nil), CGImageSourceGetCount(source) > 0,
          CGImageSourceCreateImageAtIndex(source, 0, nil) != nil,
          let type = (CGImageSourceGetType(source) as String?).flatMap({ UTType($0) }), type.conforms(to: .image),
          let ext = type.preferredFilenameExtension else { return nil }
    let last = (name as NSString).lastPathComponent
    let known = UTType(filenameExtension: (last as NSString).pathExtension) == type
    let stem = String((known ? (last as NSString).deletingPathExtension : last).drop { $0 == "." || $0 == "/" })
    return (stem.isEmpty ? "picture" : stem) + "." + ext
}

/// `fox.png`, or `fox-2.png` if there is one: a station must not write over the pictures that are there.
func freeFile(_ name: String, in folder: URL) -> URL {
    let (stem, ext) = ((name as NSString).deletingPathExtension, (name as NSString).pathExtension)
    var file = folder.appendingPathComponent(name), number = 1
    while FileManager.default.fileExists(atPath: file.path) {
        number += 1
        file = folder.appendingPathComponent("\(stem)-\(number).\(ext)")
    }
    return file
}

func notify(_ text: String) {
    let esc = text.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "'")
    let p = Process()
    p.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
    p.arguments = ["-e", "display notification \"\(esc)\" with title \"Verso Deck\""]
    try? p.run()
}

/// A station may word its text as a whole ("Stop the model? The answer is cut off"); under a title that already asks,
/// only what follows the question is shown.
func afterQuestion(_ text: String) -> String {
    guard let mark = text.firstIndex(where: { "?？".contains($0) }) else { return text }
    let rest = text[text.index(after: mark)...].trimmingCharacters(in: .whitespacesAndNewlines)
    return rest.isEmpty ? text : rest
}

/// A change of the station: what the API is asked to do.
enum StationChange {
    case start(engine: String, preset: String?)
    case stop(engine: String)
    case action(String)

    func run(_ c: VersoClient, confirm: Bool) async throws -> Station {
        switch self {
        case let .start(engine, preset): return try await c.start(engine, preset: preset, confirm: confirm)
        case let .stop(engine): return try await c.stop(engine, confirm: confirm)
        case let .action(id): return try await c.action(id, confirm: confirm)
        }
    }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
    var settingsWindow: NSWindow?
    var resultWindow: NSWindow?
    var pairWindow: NSWindow?
    let menu = NSMenu()
    let server = LocalServer()
    /// The station's chat on 127.0.0.1 for pi and OpenCode (ChatProxy.swift); VERSO_CHAT_PROXY_PORT — another port,
    /// for a check next to the installed app
    let chatProxy = ChatProxy(port: ProcessInfo.processInfo.environment["VERSO_CHAT_PROXY_PORT"].flatMap(UInt16.init)
                                    ?? ChatProxy.defaultPort)
    /// Links with other programs on this Mac (apps/deck/macos/Sources/Integrations/), each off until switched on in Settings.
    let integrations = Integrations.standard()
    var permissions: [String]?   // of this device, from /me at the last refresh
    var deviceID: String?        // the station's name for this device, from there too
    var watches: [Task<Void, Never>] = []   // /station/stream and /events: changes as they happen, polling is the fallback
    var profile: VersoProfile?
    var client: VersoClient?
    var state: PCState? { didSet { rememberPreset() } }   // nil — not checked yet
    var stats: PCStats?
    var catalog: [VersoTool] = []
    var currentRun: VersoRun?             // of the app's own job
    var activeRuns: [VersoRun] = []       // all the unfinished ones this device may see
    var runsHeard = 0                     // how many events: an answer older than the last one is not taken
    var recentRuns: [VersoRun] = []       // finished ones, newest first, whoever started them
    var recentLoaded = false              // the station was asked for them; since then they come with the events
    var ownRuns: Set<String> = []         // started here since the launch
    var pipelines: [VersoPipeline] = []   // the latest ones, of the last refresh
    var drawTool: String?        // the Verso tool behind "Draw", when the station has it
    var refreshing = false
    var lastRefresh = Date.distantPast
    var statsInFlight = false
    var lastPanelPoll = Date.distantPast   // the Atoll tab is open — poll more often
    var menuOpen = false
    /// What the menu was built for. While it is open and this stays the same, its rows keep their places under the
    /// cursor (`updateOpenMenu`), and it is built again once closed.
    private var menuShows = ""
    private var menuStale = false
    var chatItem: NSMenuItem?
    var busyRow: NSMenuItem?
    var taskRows: [String: (item: NSMenuItem, title: String)] = [:]
    var asking = false           // a question about a job is open (`ask`)
    var busy: String?            // an action in progress, e.g. "Starting the model…"
    var busySince: Date?
    var switching: (toServer: Bool, until: Date)?   // waiting for the station's mode to change after a command in Terminal
    var afterSwitch: (() -> Void)?           // what to do once the station reports the new mode (start a server-only preset)
    var busyIcon: String?                    // the action's icon on the notch
    var startingPreset: String?              // this chat preset is starting — the tab shows progress on its button
    var busyExpected: TimeInterval = 60      // how long the action usually takes — the progress ring on the notch
    var lastHotAt = Date.distantPast         // the GPU was last busy (> 10 %) — keep the notch shown 15 s more
    var justDone: (title: String, icon: Data?, until: Date)?   // "Done" on the notch, a picture with its thumbnail
    var history: [PCStats] = []  // load over ~2 minutes — charts in the tab
    var lastError: (text: String, at: Date)?   // the last failure — shown in the Atoll tab
    var thumbs: [String: Data] = [:]           // image thumbnails for the tab (by file key)
    var timers: [Timer] = []
    let launchedAt = Date()
    var stationUpdate: NewVersion?
    var stationUpdating = false   // the station installs it now
    var stationByHand = false     // …and waits for somebody to restart it there
    var stationRestarts = false   // a new version is installed there and waits for the running jobs
    var deckUpdate: NewVersion?
    var nextUpdateCheck = Date.distantPast
    /// LocalServer is listening and the page was built: the surfaces are told about its changes.
    private var pageReady = false

    /// Hide the menu bar icon while the Atoll tab works (the menu is the "⋯" button in the tab). Only when asked to:
    /// an icon that goes away by itself looks like an app that quit.
    var hideIcon: Bool {
        get { UserDefaults.standard.bool(forKey: "hideIconWithAtoll") }
        set { UserDefaults.standard.set(newValue, forKey: "hideIconWithAtoll") }
    }

    /// The menu header's title: the profile's name, else "Station" (the station's own name is a later task).
    var defaultStationTitle: String {
        let host = profile?.urls.first.flatMap { URL(string: $0)?.host }
        if let name = profile?.name, name != host { return name }
        return L("menu.station")
    }

    func applicationDidFinishLaunching(_ n: Notification) {
        installEditMenu()
        menu.delegate = self
        menu.autoenablesItems = false
        item.menu = menu
        setIcon("desktopcomputer")
        // Don't flash the icon on launch: give Atoll a few seconds to show the tab
        item.isVisible = !(hideIcon && integrations.surfaces.contains { $0.mayShowSoon })
        DispatchQueue.main.asyncAfter(deadline: .now() + 8) { self.updateIconVisibility() }

        server.handler = { [weak self] path, query in
            MainActor.assumeIsolated { self?.handle(path: path, query: query) ?? (500, Data(), nil) }
        }
        server.onReady = { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.pageReady = true
                self.integrations.pageChanged(self.panelHTML())
                // for checks without Atoll (docs/deck.md): where the tab's server listens
                if ProcessInfo.processInfo.environment["VERSO_PANEL_LOG"] == "1" {
                    FileHandle.standardError.write(Data("panel http://127.0.0.1:\(self.server.port) t=\(self.server.token)\n".utf8))
                }
                self.changed()
            }
        }
        server.start()
        integrations.startAll(self)
        // a request through the chat proxy does not survive a sleep: after waking it gets a minute, then 502
        let proxy = chatProxy
        let workspace = NSWorkspace.shared.notificationCenter
        workspace.addObserver(forName: NSWorkspace.willSleepNotification, object: nil, queue: nil) { _ in proxy.slept() }
        workspace.addObserver(forName: NSWorkspace.didWakeNotification, object: nil, queue: nil) { _ in proxy.woke() }

        rebuild()
        refresh()
        timers = [
            Timer.scheduledTimer(withTimeInterval: 60, repeats: true) { [weak self] _ in MainActor.assumeIsolated { self?.refresh() } },
            Timer.scheduledTimer(withTimeInterval: 3, repeats: true) { [weak self] _ in MainActor.assumeIsolated { self?.tick() } },
        ]
        // under an open question or form too: the notch and the tab show the station meanwhile
        timers.forEach { RunLoop.main.add($0, forMode: .modalPanel) }
    }

    /// The app has no menu bar of its own, and without an Edit menu ⌘V, ⌘C, ⌘X, ⌘A and ⌘Z do nothing in text
    /// fields (the pairing link, the drawing prompt): key equivalents reach a field through the main menu.
    func installEditMenu() {
        let edit = NSMenu(title: "Edit")
        for (title, action, key, mods) in [
            ("Undo", Selector(("undo:")), "z", NSEvent.ModifierFlags.command),
            ("Redo", Selector(("redo:")), "z", [.command, .shift]),
            ("Cut", #selector(NSText.cut(_:)), "x", .command),
            ("Copy", #selector(NSText.copy(_:)), "c", .command),
            ("Paste", #selector(NSText.paste(_:)), "v", .command),
            ("Select All", #selector(NSText.selectAll(_:)), "a", .command),
        ] {
            let mi = NSMenuItem(title: title, action: action, keyEquivalent: key)
            mi.keyEquivalentModifierMask = mods
            edit.addItem(mi)
        }
        let editItem = NSMenuItem(title: "Edit", action: nil, keyEquivalent: "")
        editItem.submenu = edit
        let main = NSMenu()
        main.addItem(NSMenuItem(title: "Verso Deck", action: nil, keyEquivalent: ""))
        main.addItem(editItem)
        NSApp.mainMenu = main
    }

    /// Every 3 s: the load is asked for only while someone looks at it or something runs.
    func tick() {
        let panelOpen = Date().timeIntervalSince(lastPanelPoll) < 6
        let active = (state?.chatRunning ?? false) || (state?.imagesOn ?? false) || busy != nil || state?.startingPreset != nil
        // the action's progress and "quieter when idle" depend on time — recompute the notch
        if active { integrations.sync(snapshot) }
        if let sw = switching {
            if Date() > sw.until { finishSwitch(ok: false) } else { refresh() }
            return
        }
        // somebody looks at a station that did not answer: it may be back
        if let state, !state.reachable, state.configured, panelOpen || menuOpen, Date().timeIntervalSince(lastRefresh) > 10 { refresh() }
        guard state?.reachable == true, panelOpen || menuOpen || (active && !integrations.surfaces.isEmpty) else { return }
        refreshStats()
        // a model started elsewhere is loading: follow it more often than once a minute
        let interval: TimeInterval = state?.startingPreset != nil || state?.images?.starting == true ? 6 : 15
        if (panelOpen || state?.startingPreset != nil) && Date().timeIntervalSince(lastRefresh) > interval { refresh() }
    }

    func menuWillOpen(_ m: NSMenu) {
        rebuild()
        menuOpen = true
        refresh()
        refreshStats()
    }
    func menuDidClose(_ m: NSMenu) {
        menuOpen = false
        // later: the chosen row is still to do its work
        if menuStale { onRunLoop { self.rebuild() } }
    }

    /// The icon is visible unless asked to hide or while Atoll doesn't show the tab with buttons.
    func updateIconVisibility() {
        let starting = Date().timeIntervalSince(launchedAt) < 8 && integrations.surfaces.contains { $0.mayShowSoon }
        let show = !hideIcon || !(integrations.surfaces.contains { $0.showsState } || starting)
        if item.isVisible != show { item.isVisible = show }
    }

    /// Menu at the cursor — from the "⋯" button in the Atoll tab or when the app is launched again.
    /// From the Atoll tab the notch is held open meanwhile: otherwise it closes once the cursor moves onto the menu.
    func popUpMenu(fromSurface: Bool = false) {
        NSApp.activate(ignoringOtherApps: true)
        rebuild()
        let held = fromSurface && integrations.hold(true)
        defer { if held { _ = integrations.hold(false) } }
        menu.popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)   // returns once the menu closes
    }

    /// The app was opened again (Spotlight, Finder) and there is no icon — show the menu.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        popUpMenu()
        return false
    }

    func setIcon(_ symbol: String) {
        let img = NSImage(systemSymbolName: symbol, accessibilityDescription: "Verso Deck")
            ?? NSImage(systemSymbolName: "desktopcomputer", accessibilityDescription: "Verso Deck")
        img?.isTemplate = true
        item.button?.image = img
    }

    /// The state changed: the menu and Atoll.
    func changed() {
        rebuild()
        integrations.sync(snapshot)
    }

    var snapshot: DeckSnapshot {
        // progress follows the expected duration in 5 % steps (don't poke Atoll every second); it never reaches the end
        let progress = currentRun?.progress.map { min(1, max(0, $0.value)) } ?? busySince.map { min(0.95, (Date().timeIntervalSince($0) / max(1, busyExpected) * 20).rounded(.down) / 20) }
        var snap = DeckSnapshot(state: state, stats: stats, busy: busy, busyIcon: busyIcon, progress: progress,
                                 hot: Date().timeIntervalSince(lastHotAt) < 15)
        if let d = justDone, d.until > Date() { snap.done = (d.title, d.icon) }
        return snap
    }

    /// A success notification: while the Atoll tab works the notch is enough — not duplicated in Notification Center.
    func notifyInfo(_ text: String) {
        if !integrations.surfaces.contains(where: { $0.showsState }) { notify(text) }
    }

    /// "Done" on the notch for 6 s.
    func showDone(_ title: String, icon: Data? = nil) {
        justDone = (title, icon, Date().addingTimeInterval(6))
        DispatchQueue.main.asyncAfter(deadline: .now() + 6.2) { self.changed() }
    }

    /// The profile is read on every refresh: pairing with the CLI (`verso auth pair`) is picked up without a restart.
    func currentClient() -> VersoClient? {
        let p = VersoProfile.load()
        if p != profile {
            let another = p == nil || p?.station != profile?.station
            if p?.token != profile?.token { permissions = nil; deviceID = nil }   // paired again, maybe with other rights
            profile = p
            client = p.map(VersoClient.init)
            chatProxy.use(p)
            watchStation(client)
            // new addresses of the same station change nothing of what is known and asked
            guard another else { return client }
            state = nil
            integrations.profileChanged(self)
            // the rest of a switch belongs to the station it was asked for
            if switching != nil { endSwitch() }
            afterSwitch = nil
            catalog = []
            recentRuns = []
            recentLoaded = false
            pipelines = []
            activeRuns = []
            currentRun = nil
            drawTool = nil
            stats = nil
            history = []
            lastError = nil
            justDone = nil
            // what is known of another station's version says nothing of this one
            stationUpdate = nil
            stationUpdating = false
            stationRestarts = false
            stationByHand = false
            changed()   // the buttons of the former station must not stay: they would act on this one
        }
        return client
    }

    func refresh() {
        checkDeckUpdate()
        // first: a refresh of the former station, still on its way, sees that it is out of date and starts another one
        guard let client = currentClient() else {
            state = PCState(problem: L("verso.notConfigured"), configured: false)
            changed()
            return
        }
        guard !refreshing else { return }
        refreshing = true
        rebuild()
        Task {
            var s: PCState
            do {
                async let me = try? client.me()
                let station = try await client.station()
                let who = await me
                if client === self.client { (permissions, deviceID) = (who?.permissions, who?.device?.device_id) }
                s = PCState(station: station, permissions: who?.permissions)
                // addresses added on the station after pairing: the next refresh tries them too; a network turned
                // off takes its addresses with it, and its hint stays for when no address answers
                if let name = profile?.name, client === self.client {
                    VersoProfile.remember(who?.networks, for: name)
                    let change = VersoProfile.learn(who?.addresses ?? [], networks: who?.networks, for: name)
                    if !change.added.isEmpty { NSLog("Verso: the station is also reached by \(change.added.joined(separator: ", "))") }
                    if !change.forgotten.isEmpty { NSLog("Verso: the station is no longer reached by \(change.forgotten.joined(separator: ", "))") }
                }
            } catch {
                let why = (error as? VersoError)?.text ?? error.localizedDescription
                // away from home the private network is off: its hint says what to turn on here
                s = PCState(problem: (error as? VersoError)?.kind == .unreachable
                                ? VersoProfile.unreachable(why, for: profile?.name ?? "") : why)
            }
            let reachable = s.reachable
            let heard = runsHeard, loadRecent = !recentLoaded
            async let latest = reachable ? try? client.pipelines(limit: 10) : nil
            async let status = reachable ? try? client.status() : nil
            async let unfinished = reachable ? try? client.unfinishedRuns() : nil
            async let finished = reachable && loadRecent ? try? client.finishedRuns() : nil
            let tools = reachable ? try? await client.tools() : nil
            let started = await latest
            let stationStatus = await status
            let runs = await unfinished
            let recent = await finished
            guard client === self.client else { refreshing = false; refresh(); return }
            // one answer that did not come takes no buttons away
            if let tools { catalog = tools }
            pipelines = started ?? []
            if heard == runsHeard, let runs { activeRuns = runs }
            if let recent {
                // those that ended while it was asked are newer
                let known = Set(recent.map(\.run_id))
                recentRuns = recentRuns.filter { !known.contains($0.run_id) } + recent
                recentLoaded = true
            }
            let wanted = UserDefaults.standard.string(forKey: "drawTool") ?? "verso/image"
            drawTool = catalog.first { $0.tool_id == wanted && $0.available }?.tool_id
            state = s
            if reachable {
                stationRestarts = stationStatus?.restart_pending == true
                stationByHand = stationStatus?.restart_by_hand == true
                stationUpdating = stationStatus?.update?.running == true
                stationUpdate = stationRestarts ? nil : stationStatus?.update_available
                tellOnce(stationUpdate, "station")
            }
            integrations.stationChanged(self, s)
            if !s.reachable { stats = nil; history = [] }
            refreshing = false
            lastRefresh = Date()
            if let sw = switching, s.reachable, s.server == sw.toServer { finishSwitch(ok: true) }
            changed()
        }
    }

    // MARK: station events

    /// Follow `/station/stream`: a preset switched on the phone or on the station reaches the menu, the Atoll tab and
    /// the agents' configs at once. The same with `/events`: runs of the agents and of other devices of the user.
    func watchStation(_ client: VersoClient?) {
        watches.forEach { $0.cancel() }
        watches = []
        guard let client else { return }
        watches = [
            watch("station") { [weak self] in
                try await client.watchStation { station in await MainActor.run { self?.stationChanged(station, from: client) } }
            },
            watch("run") { [weak self] in
                try await client.watchRuns { event in await MainActor.run { self?.runsChanged(event, from: client) } }
            },
        ]
    }

    /// A broken connection (sleep, another network) is made again, waiting 2 s, then up to 30 s; a server without the
    /// stream leaves the app on polling.
    private func watch(_ what: String, _ body: @escaping () async throws -> Void) -> Task<Void, Never> {
        Task {
            var pause: UInt64 = 2
            while !Task.isCancelled {
                let begun = Date()
                do {
                    try await body()
                } catch let e as VersoError where e.code == "no_stream" {
                    NSLog("Verso: the station has no \(what) events, polling it")
                    return
                } catch is CancellationError {
                    return
                } catch {
                    NSLog("Verso: \(what) events: \(error.localizedDescription)")
                }
                if Date().timeIntervalSince(begun) > 30 { pause = 2 }   // it was connected
                try? await Task.sleep(nanoseconds: pause * 1_000_000_000)
                pause = min(pause * 2, 30)
            }
        }
    }

    func stationChanged(_ station: Station, from c: VersoClient) {
        // until the first refresh the device's permissions are unknown: it shows the state
        guard c === client, state != nil else { return }
        let s = PCState(station: station, permissions: permissions)
        state = s
        if let sw = switching, s.server == sw.toServer { finishSwitch(ok: true) }
        integrations.stationChanged(self, s)
        changed()
    }

    // MARK: station mode (server / desktop)

    /// The station's driver switches the mode; its error (e.g. it has no right to switch without a password) is shown
    /// as is. The app waits until the station reports the new mode — up to 3 minutes.
    /// Without `confirmed` the station decides whether the switch stops something; when it asks, the user sees its
    /// own reason and the switch is repeated with consent.
    func switchMode(toServer: Bool, confirmed: Bool = false) {
        guard busy == nil, let client else { return }
        if let s = state, s.reachable, s.server == toServer { return }
        let id = toServer ? "mode.server" : "mode.desktop"
        busy = L(toServer ? "busy.toServer" : "busy.toDesktop")
        busyIcon = toServer ? "server.rack" : "display"
        busyExpected = 20
        busySince = Date()
        lastError = nil
        switching = (toServer, Date().addingTimeInterval(180))
        let asked = profile?.station
        changed()
        Task {
            do {
                let station = try await client.action(id, confirm: confirmed)
                guard switching != nil, asked == profile?.station else { return }
                apply(station)
            } catch let e as VersoError where e.kind == .confirmationRequired && !confirmed {
                guard switching != nil, asked == profile?.station else { return }
                let then = afterSwitch
                cancelSwitch()
                let mode = state?.station?.action(id)?.title
                ask(Question(title: mode.map { $0 + "?" }, text: e.text, ok: mode, station: asked) { yes in
                    guard yes else { return }
                    self.switchMode(toServer: toServer, confirmed: true)
                    if self.switching != nil { self.afterSwitch = then }
                })
                return
            } catch {
                guard switching != nil, asked == profile?.station else { return }
                let why = (error as? VersoError)?.text ?? error.localizedDescription
                NSLog("Verso: \(id): \(why)")
                endSwitch()
                lastError = (why, Date())
                notify(L("notify.error", why))
                changed()
            }
            refresh()
        }
    }

    /// A station from a change's answer: shown at once, without waiting for the next refresh.
    func apply(_ station: Station) {
        let s = PCState(station: station, permissions: state?.mayControl == true ? nil : [])
        state = s
        if let sw = switching, s.server == sw.toServer { finishSwitch(ok: true) }
        changed()
    }

    /// Power the station off: the driver stops the models gracefully first. Only the station's button turns it on.
    func powerOff() {
        act(.action("poweroff"), confirmed: true, busyText: L("busy.poweroff"), icon: "power", expected: 20, doneNote: L("done.poweroff"))
    }

    func confirmStopAll() {
        let cuts = (state?.station?.engines ?? []).filter(\.on).compactMap(\.stop_confirm).map(afterQuestion)
        let why = cuts.isEmpty ? L("confirm.stopText") : cuts.joined(separator: "\n")
        if askStation(why, title: L("confirm.stopTitle"), ok: L("confirm.stopOK")) { stopAll() }
    }

    func confirmPowerOff() {
        let why = state?.station?.action("poweroff")?.confirm.map(afterQuestion) ?? L("confirm.powerText")
        if askStation(why, title: L("confirm.powerTitle"), ok: L("confirm.powerOK")) { powerOff() }
    }

    /// The station asked for consent itself (`confirmation_required`): its reason, and the change again with consent.
    /// `station` — the one the question is about, if some time has passed since. The answer is no for any other one:
    /// the user may choose another station even while the question is open. `ok` names what the button does.
    func askStation(_ reason: String, _ station: String? = nil, title: String? = nil, ok: String? = nil, no: String? = nil) -> Bool {
        let asked = station ?? profile?.station
        guard asked == profile?.station else { return false }
        let alert = NSAlert()
        alert.messageText = title ?? L("confirm.requiredTitle")
        alert.informativeText = reason
        alert.addButton(withTitle: ok ?? L("confirm.requiredOK"))
        alert.addButton(withTitle: no ?? L("draw.cancel"))
        NSApp.activate(ignoringOtherApps: true)
        return alert.runModal() == .alertFirstButtonReturn && asked == profile?.station
    }

    /// Ask what came up in a job. The app is busy with the question until it is answered: another action started
    /// meanwhile would leave the answer with nothing to do, and a run waiting for it forever.
    func ask(_ question: Question) {
        busy = L("busy.question")
        busyIcon = "questionmark.circle"
        busySince = nil
        asking = true
        changed()
        onRunLoop {
            let yes = self.askStation(question.text, question.station, title: question.title, ok: question.ok)
            self.asking = false
            self.busy = nil
            self.busyIcon = nil
            self.changed()
            question.answer(yes)
        }
    }

    /// A run waits with `engine_switch_needed`: its engine would stop what the GPU holds now. The user is asked, and
    /// the consent goes to the same run (`allowed`), which keeps its place in the queue; a refusal cancels it.
    func askSwitch(_ run: VersoRun, client: VersoClient, title: String? = nil, _ text: String, ok: String, allowed: @escaping @MainActor () -> Void) async throws {
        let id = run.run_id
        guard state?.canControl == true else {
            try await client.cancelRun(id)
            throw VersoError(kind: .server, code: nil, text: L("draw.mayNotSwitch"))
        }
        throw Question(title: title, text: text, ok: ok, station: client.station) { yes in
            if yes, self.current(client), self.state?.canControl == true { allowed() }
            else { Task { try? await client.cancelRun(id) } }
        }
    }

    /// Nothing is switched or waits for a switch any more.
    private func endSwitch() {
        switching = nil
        afterSwitch = nil
        busy = nil
        busySince = nil
    }

    func finishSwitch(ok: Bool) {
        guard let sw = switching else { return }
        let then = afterSwitch
        endSwitch()
        if ok {
            let note = L(sw.toServer ? "done.toServer" : "done.toDesktop")
            showDone(note)
            notifyInfo(note)
        }
        else { lastError = (L("switch.timeout"), Date()) }
        changed()
        if ok, let then { then() }
    }

    /// "Stop waiting": the station is slow to report the new mode and the user no longer wants to wait.
    func cancelSwitch() {
        guard switching != nil else { return }
        endSwitch()
        changed()
        refresh()
    }

    func refreshStats() {
        guard !statsInFlight, let client else { return }
        statsInFlight = true
        Task {
            let s = (try? await client.stats()).flatMap(PCStats.init(json:))
            statsInFlight = false
            guard client === self.client else { return }
            if let s {
                history.append(s); if history.count > 40 { history.removeFirst() }
                if s.gpu > 10 { lastHotAt = Date() }
            }
            guard s != stats else { return }
            stats = s
            changed()
        }
    }

    /// A background job (a station change or a run): the busy state for the notch, a notification, then a refresh.
    /// icon and expected — the notch's symbol and the expected duration for its progress ring.
    /// alwaysNotify — the result waits for the user, who may have left: "done" on the notch alone is easy to miss.
    func act(busyText: String, icon: String, expected: TimeInterval, startNote: String? = nil, doneNote: String? = nil,
             alwaysNotify: Bool = false, work: @escaping (VersoClient) async throws -> Void) {
        guard busy == nil, let client else { return }
        busy = busyText
        busyIcon = icon
        busyExpected = expected
        justDone = nil
        busySince = Date()
        let asked = profile?.station
        lastError = nil
        if let s = startNote { notifyInfo(s) }
        changed()
        Task {
            var failure: String?, done = false, question: Question?
            do { try await work(client); done = true }
            catch is CancellationError {}   // ended on purpose
            catch let q as Question { question = q }
            catch { failure = (error as? VersoError)?.text ?? error.localizedDescription }
            busy = nil
            currentRun = nil
            busySince = nil
            busyIcon = nil
            startingPreset = nil
            if let failure {
                // of the former station, it says nothing of the one shown now
                if asked == profile?.station { lastError = (failure, Date()) }
                notify(L("notify.error", failure))
            } else if done, let doneNote {
                showDone(doneNote)
                if alwaysNotify { notify(doneNote) } else { notifyInfo(doneNote) }
            }
            if let question { ask(question) } else { changed() }
            refresh()
            refreshStats()
        }
    }

    /// A station change. `confirmed` — the user already agreed to stop what runs (the menu's alert, the tab's second
    /// press); otherwise the station decides, and when it asks, the app asks the user with its reason.
    func act(_ change: StationChange, confirmed: Bool, busyText: String, icon: String, expected: TimeInterval,
             startNote: String? = nil, doneNote: String? = nil, then: (() -> Void)? = nil) {
        let asked = profile?.station
        act(busyText: busyText, icon: icon, expected: expected, startNote: startNote, doneNote: doneNote) { client in
            do {
                let station = try await change.run(client, confirm: confirmed)
                guard await MainActor.run(body: { asked == self.profile?.station }) else { return }
                await MainActor.run { self.state = PCState(station: station, permissions: self.state?.mayControl == true ? nil : []) }
            } catch let e as VersoError where e.kind == .confirmationRequired && !confirmed {
                let (title, ok) = await MainActor.run { self.words(change) }
                throw Question(title: title, text: e.text, ok: ok, station: asked) { yes in
                    guard yes else { return }
                    self.act(change, confirmed: true, busyText: busyText, icon: icon, expected: expected,
                             doneNote: doneNote, then: then)
                }
            }
            if let then { await MainActor.run { then() } }
        }
    }

    /// The title and the button of the question about a change.
    private func words(_ change: StationChange) -> (title: String?, ok: String?) {
        switch change {
        case .start: return (nil, L("confirm.startOK"))
        case let .stop(engine):
            let title = state?.station?.engines.first { $0.engine_id == engine }?.title ?? engine
            return (L("panel.askStop", title), L("panel.askStopOK"))
        case let .action(id):
            let title = state?.station?.action(id)?.title
            return (title.map { $0 + "?" }, title)
        }
    }

    // MARK: actions (shared by the menu and the Atoll tab)

    func startChat(_ preset: String? = nil, confirmed: Bool = false) {
        guard busy == nil, let engine = state?.chat else { return }
        let what = [engine.title, engine.presetTitle(preset)].compactMap { $0 }.joined(separator: " · ")
        startingPreset = preset ?? state?.preset ?? state?.presets.first?.key
        act(.start(engine: engine.engine_id, preset: preset), confirmed: confirmed, busyText: L("busy.startEngine", what),
            icon: DeckSymbols.chat, expected: 120, startNote: L("note.startEngine", what), doneNote: L("done.startEngine", what))
    }
    /// A server-only preset from the desktop: server mode first, then the preset — the station refuses it otherwise.
    func serverThenStartChat(_ preset: String) {
        guard let s = state, s.reachable, busy == nil else { return }
        if s.server { startChat(preset); return }
        // the station asks about the switch and, if the preset would stop something else, about that too
        afterSwitch = { [weak self] in self?.startChat(preset) }
        switchMode(toServer: true)
        if switching == nil { afterSwitch = nil }   // the switch did not start
    }
    /// preset: start or restart the image engine with it (this interrupts its queue), then its page over the tunnel
    func openImages(_ preset: String? = nil, confirmed: Bool = false) {
        guard let engine = state?.images else { return }
        if engine.on && (preset == nil || preset == engine.preset) { openWeb(8188, "/?workflows=presets"); return }
        act(.start(engine: engine.engine_id, preset: preset), confirmed: confirmed, busyText: L("busy.startEngine", engine.title),
            icon: DeckSymbols.images, expected: 60) { self.openWeb(8188, "/?workflows=presets") }
    }
    /// Stop every engine that runs, one by one.
    func stopAll() {
        let engines = (state?.station?.engines ?? []).filter(\.on).map(\.engine_id)
        guard !engines.isEmpty else { return }
        act(busyText: L("busy.stop"), icon: "power", expected: 10, doneNote: L("done.stop")) { client in
            for e in engines { _ = try await client.stop(e, confirm: true) }
        }
    }
    func stopEngine(_ e: Station.Engine) {
        act(.stop(engine: e.engine_id), confirmed: true, busyText: L("busy.stopEngine", e.title), icon: "stop.circle",
            expected: 10, doneNote: L("done.stopEngine", e.title))
    }
    func startEngine(_ e: Station.Engine, preset: String? = nil) {
        act(.start(engine: e.engine_id, preset: preset), confirmed: false, busyText: L("busy.startEngine", e.title),
            icon: "play.circle", expected: 60, doneNote: L("done.startEngine", e.title))
    }
    func freeResources() {
        act(.action("free"), confirmed: false, busyText: L("busy.free"), icon: "leaf.fill", expected: 10, doneNote: L("done.free"))
    }

    /// A picture by the station's drawing tool: a Verso run, its images downloaded to ~/Downloads/Verso and opened.
    /// `waiting` — the ID of a run that waited for the user's consent and has it now (`askSwitch`).
    func draw(_ prompt: String, waiting: String? = nil) {
        guard let tool = drawTool, !tool.isEmpty else { return }
        act(busyText: L("busy.draw", prompt), icon: "wand.and.stars", expected: 45, startNote: L("busy.draw", prompt)) { client in
            var run: VersoRun
            if let waiting {
                run = try await client.allowEngineSwitch(waiting)
            } else {
                run = try await client.createRun(tool: tool, input: ["prompt": prompt])
            }
            run = try await client.follow(run) { run in
                self.track(run, client: client)
                if run.wait_reason == "engine_switch_needed" && waiting == nil {
                    try await self.askSwitch(run, client: client, L("draw.switchNeeded"), ok: L("draw.switchOK")) {
                        self.draw(prompt, waiting: run.run_id)
                    }
                }
            }
            self.track(run, client: client)
            if run.status == "cancelled" { throw CancellationError() }
            guard run.status == "succeeded" else {
                throw VersoError(kind: .server, code: run.error?.code, text: run.error?.shown ?? L("act.failed", L("busy.drawShort")))
            }
            try? FileManager.default.createDirectory(atPath: outDir, withIntermediateDirectories: true)
            var paths: [String] = []
            for a in run.artifacts ?? [] where a.media_type.hasPrefix("image/") {
                let data = try await client.artifact(a.artifact_id)
                guard let name = pictureName(a.name, data) else { continue }
                let file = freeFile(name, in: URL(fileURLWithPath: outDir))
                try data.write(to: file, options: .withoutOverwriting)
                paths.append(file.path)
            }
            guard !paths.isEmpty else { throw VersoError(kind: .server, code: nil, text: L("draw.noPicture")) }
            await MainActor.run { self.drawn(prompt, paths) }
        }
    }

    func drawn(_ prompt: String, _ paths: [String]) {
        for path in paths.reversed() { images = [(path, prompt)] + images.filter { $0.path != path } }
        paths.forEach { NSWorkspace.shared.open(URL(fileURLWithPath: $0)) }
        showDone(L("done.draw"), icon: paths.first.flatMap { jpeg($0, height: 44, quality: 0.7) })
    }

    /// The latest generated images with prompts, newest first (up to 8; deleted files are skipped).
    var images: [(path: String, prompt: String)] {
        get {
            let d = UserDefaults.standard
            let list = (d.array(forKey: "images") as? [[String: String]] ?? []).compactMap { e in
                e["path"].map { ($0, e["prompt"] ?? "") }
            }
            return list.filter { FileManager.default.fileExists(atPath: $0.0) }
        }
        set {
            UserDefaults.standard.set(newValue.prefix(8).map { ["path": $0.path, "prompt": $0.prompt] }, forKey: "images")
        }
    }

    /// The image key for the tab: changes when the file changes.
    func imageKey(_ path: String) -> String {
        let m = (try? FileManager.default.attributesOfItem(atPath: path)[.modificationDate] as? Date) ?? nil
        return "\(path.hashValue & 0xffffff)-\(Int(m?.timeIntervalSince1970 ?? 0))"
    }

    /// The image by its key: its place in the strip may have changed since the tab saw it.
    func imagePath(_ key: String?) -> String? { images.first { imageKey($0.path) == key }?.path }

    /// A JPEG thumbnail (120 px high) — the tab doesn't need a multi-megabyte PNG.
    func thumbnail(_ path: String) -> Data? {
        let key = imageKey(path)
        if let t = thumbs[key] { return t }
        guard let data = jpeg(path, height: 120) else { return nil }
        if thumbs.count > 16 { thumbs = [:] }
        thumbs[key] = data
        return data
    }

    /// To the Trash (can be restored) and off the strip; the station keeps the run's result.
    func trashImage(_ path: String) {
        do { try FileManager.default.trashItem(at: URL(fileURLWithPath: path), resultingItemURL: nil) }
        catch { NSLog("Verso: could not move to the Trash: \(error.localizedDescription)") }
        images = images.filter { $0.path != path }
        changed()
    }

    private var sshHosts: [String] { StationSSH.hosts(client?.address, profile?.urls ?? []) }
    private func sshFailed(_ key: String) {
        lastError = (L(key), Date())
        notify(L(key))
        changed()
    }
    func openTerminal() {
        guard let host = sshHosts.first, StationSSH.openTerminal(host) else { sshFailed("ssh.noTerminal"); return }
    }
    /// The station installs its new version itself: the administrator allowed that once.
    func updateStation() {
        guard let client, !stationUpdating else { return }
        let asked = profile?.station
        stationUpdating = true
        changed()
        Task {
            var failure: String?
            var known = true, byHand = false
            do {
                let before = try await client.status().server_version
                var status = try await client.updateStation()
                let until = Date().addingTimeInterval(1800)
                while status.update?.running == true, Date() < until {
                    try? await Task.sleep(nanoseconds: 2_000_000_000)
                    // it may be restarting: no answer is no failure
                    if let now = try? await client.status() { status = now }
                }
                failure = status.update?.error
                // it forgets the update when it restarts: then the version tells how it went
                byHand = status.restart_by_hand == true
                known = status.update?.running == false || status.restart_pending == true || status.server_version != before
            } catch { failure = (error as? VersoError)?.text ?? error.localizedDescription }
            guard asked == profile?.station else { return }   // the menu shows another station now
            stationUpdating = false
            let text = failure.map { L("update.stationFailed", $0) } ?? L(!known ? "update.stationUnknown" : byHand ? "update.stationByHand" : "update.stationInstalled")
            if failure != nil || !known { lastError = (text, Date()) }
            notify(text)
            changed()
            refresh()
        }
    }
    /// The same in a terminal, where sudo asks for the administrator's password. The command is Deck's own: the station
    /// only names its package manager. `allow` — and let the station do it itself from now on.
    func updateStationInTerminal(allow: Bool) {
        let command = DeckUpdates.aptCommand + (allow ? " && " + DeckUpdates.allowCommand : "")
        guard let host = sshHosts.first,
              StationSSH.openTerminal(host, running: command, after: L("update.stationAfter"))
        else { sshFailed("ssh.noTerminal"); return }
    }
    /// The web pages of the chat and image engines listen only on the station: they open through an SSH forward.
    func openWeb(_ port: Int, _ path: String = "/") {
        let hosts = sshHosts, client = self.client
        DispatchQueue.global().async {
            let local = StationSSH.forward(port, hosts: hosts)
            DispatchQueue.main.async {
                if let local, let url = URL(string: "http://localhost:\(local)\(path)") { NSWorkspace.shared.open(url) }
                else if client === self.client { onRunLoop { self.showSSHHelp() } }
            }
        }
    }
    func openChat() { openWeb(8080) }
    func openFolder() {
        try? FileManager.default.createDirectory(atPath: outDir, withIntermediateDirectories: true)
        NSWorkspace.shared.open(URL(fileURLWithPath: outDir))
    }

    // MARK: station profile

    @objc func chooseProfile(_ sender: NSMenuItem) {
        guard let name = sender.representedObject as? String else { return }
        UserDefaults.standard.set(name, forKey: "versoProfile")
        state = nil
        refresh()
    }

    /// The station of this client is still the chosen one. Not `===`: a new address or token makes a new client.
    func current(_ client: VersoClient?) -> Bool {
        client != nil && client?.station == profile?.station
    }

    // MARK: menu

    func add(_ title: String, _ symbol: String? = nil, enabled: Bool = true, to submenu: NSMenu? = nil, action: (() -> Void)? = nil) {
        let mi = NSMenuItem(title: title, action: action == nil ? nil : #selector(clicked(_:)), keyEquivalent: "")
        mi.target = self
        mi.isEnabled = enabled && (action != nil)
        if let symbol { mi.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil) }
        if let action { mi.representedObject = ActionBox(action) }
        (submenu ?? menu).addItem(mi)
    }

    func addInfo(_ title: String, _ symbol: String? = nil) {
        let mi = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        mi.isEnabled = false
        if let symbol { mi.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil) }
        menu.addItem(mi)
    }

    @objc func clicked(_ sender: NSMenuItem) { (sender.representedObject as? ActionBox)?.run() }

    /// The load for the header, unless it is switched off in Settings.
    var shownStats: PCStats? { UserDefaults.standard.object(forKey: "deckMetrics") as? Bool ?? true ? stats : nil }

    func rebuild() {
        setIcon(state?.reachable == false ? "desktopcomputer.trianglebadge.exclamationmark"
                : state?.chatRunning == true ? "brain" : state?.imagesOn == true ? "photo" : "desktopcomputer")
        let shows = "\(profile?.station ?? "") \(state.map { "\($0.reachable)" } ?? "\(refreshing)")"
        if menuOpen, shows == menuShows {
            menuStale = true
            updateOpenMenu()
            return
        }
        menuShows = shows
        menuStale = false
        menu.removeAllItems()
        busyRow = nil
        taskRows = [:]
        let free = busy == nil

        if state?.reachable != true, let busy { addInfo(busy, "hourglass") }
        else if refreshing && state == nil { addInfo(L("status.checking"), "hourglass") }

        if let s = state, !s.reachable {
            if s.configured {
                addInfo(L("menu.unreachable"))
                if let p = s.problem {
                    addInfo(fit(p), "exclamationmark.triangle")
                    menu.items.last?.toolTip = p
                }
                add(L("menu.retry"), "arrow.clockwise") { self.refresh() }
            } else {
                addInfo(L("verso.notConfigured"))
                add(L("menu.pair"), "qrcode") { self.pairStation() }
            }
            addCommon()
            return
        }
        let s = state ?? PCState()
        if let station = s.station {
            addWaiting()
            let header = NSMenuItem()
            header.view = DeckHeader(name: defaultStationTitle, station: station, stats: shownStats,
                                     address: client?.address ?? profile?.urls.first,
                                     onEngine: s.canControl ? { [weak self] in self?.showDeckPresets($0) } : nil)
            menu.addItem(header)
        }
        if let b = s.busy { addInfo(b, "list.number") }
        if !s.gpuOthers.isEmpty { addInfo(L("menu.gpuOthers", s.gpuOthers.joined(separator: ", ")), "exclamationmark.triangle") }
        if s.station != nil { addTasks() }
        if switching != nil { add(L("menu.cancelSwitch"), "xmark") { self.cancelSwitch() } }
        if s.station != nil {
            menu.addItem(.separator())
            let available = free && !s.queueRunning
            addChatButton()
            addShortcuts(s, available: available)
            addCatalog(available: available)
            if menu.items.last?.isSeparatorItem == false { menu.addItem(.separator()) }
        }
        if s.canControl {
            addControls(s)
        } else if s.station?.controllable == false {
            addInfo(L("menu.noDriver"), "info.circle")
        }
        addRights(s)
        addActivity(s)
        addCommon()
    }

    func performStationAction(_ action: Station.Action) {
        guard state?.canControl == true, busy == nil, state?.busy == nil else { return }
        switch action.action_id {
        case "poweroff": confirmPowerOff()
        case "mode.server": switchMode(toServer: true)
        case "mode.desktop" where state?.station?.action("mode.server") != nil: switchMode(toServer: false)
        default:
            act(.action(action.action_id), confirmed: false, busyText: action.title, icon: "gearshape", expected: 15)
        }
    }

    func addCommon() {
        if menu.items.last?.isSeparatorItem == false { menu.addItem(.separator()) }
        add(L("menu.folder"), "folder") { self.openFolder() }
        // the station: its address now, other paired stations and pairing a new one
        let st = NSMenuItem(title: L("menu.station"), action: nil, keyEquivalent: "")
        st.image = NSImage(systemSymbolName: "desktopcomputer", accessibilityDescription: nil)
        let sub = NSMenu()
        if let p = profile {
            let at = NSMenuItem(title: L("menu.stationAt", p.name, client?.address ?? p.urls[0]), action: nil, keyEquivalent: "")
            at.isEnabled = false
            sub.addItem(at)
            sub.addItem(.separator())
        }
        let names = VersoProfile.names()
        if names.count > 1 {
            for n in names {
                let mi = NSMenuItem(title: n, action: #selector(chooseProfile(_:)), keyEquivalent: "")
                mi.target = self
                mi.representedObject = n
                mi.state = n == profile?.name ? .on : .off
                sub.addItem(mi)
            }
            sub.addItem(.separator())
        }
        sub.autoenablesItems = false
        add(L("menu.refresh"), "arrow.clockwise", to: sub) { self.refresh(); self.refreshStats() }
        add(L("menu.terminal"), "terminal", to: sub) { self.openTerminal() }
        sub.addItem(.separator())
        add(L("menu.pair"), to: sub) { self.pairStation() }
        st.submenu = sub
        menu.addItem(st)
        decorateDeckMenu()
        menu.addItem(.separator())
        for i in integrations.all where integrations.isOn(i.id) {
            if let problem = i.problem { addInfo(problem, "exclamationmark.triangle") }
        }
        addUpdates()
        add(L("deck.settings") + "…", "gearshape") { self.showSettings() }
        menu.items.last?.keyEquivalent = ","
        add(L("menu.quit"), "xmark.circle") {
            self.integrations.shutdown { NSApp.terminate(nil) }
        }
    }

    func choosePalette(_ p: Palette) {
        Palette.current = p
        if pageReady { integrations.pageChanged(panelHTML()) }
        changed()
    }

    func setHideIcon(_ hide: Bool) {
        hideIcon = hide
        updateIconVisibility()
    }

    func toggleLogin() {
        do {
            if SMAppService.mainApp.status == .enabled { try SMAppService.mainApp.unregister() }
            else { try SMAppService.mainApp.register() }
        } catch {
            notify(L("login.error", error.localizedDescription))
        }
        rebuild()
    }

    func drawPrompt() {
        let asked = profile?.station
        let alert = NSAlert()
        alert.messageText = L("draw.title")
        alert.addButton(withTitle: L("draw.ok"))
        alert.addButton(withTitle: L("draw.cancel"))
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 260, height: 24))
        field.placeholderString = L("draw.placeholder")
        alert.accessoryView = field
        alert.window.initialFirstResponder = field
        NSApp.activate(ignoringOtherApps: true)
        guard alert.runModal() == .alertFirstButtonReturn else { return }
        let prompt = field.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !prompt.isEmpty, asked == profile?.station else { return }
        draw(prompt)
    }
}

/// Run what waits in a window or a menu (a question, a form) when it was asked for by a Task or by the tab. On the main
/// queue it would hold back all that comes there after it, the station's answers and the tab's requests, until it
/// closes; called by the run loop, it does not.
@MainActor func onRunLoop(_ body: @escaping @MainActor () -> Void) {
    RunLoop.main.perform(inModes: [.default, .modalPanel]) { MainActor.assumeIsolated { body() } }
    CFRunLoopWakeUp(CFRunLoopGetMain())
}

/// Thrown by a job that cannot go on without the user's consent: the question is asked once the job has ended.
struct Question: Error, @unchecked Sendable {
    let title: String?     // nil — the general one, about what runs on the station
    let text: String
    let ok: String?        // the button that agrees
    let station: String?   // the one it is about
    let answer: @MainActor (Bool) -> Void
}

final class ActionBox: NSObject {
    let fn: () -> Void
    init(_ fn: @escaping () -> Void) { self.fn = fn }
    func run() { fn() }
}

#if !DECK_CHECK
@main
enum Main {
    static func main() {
        let app = NSApplication.shared
        let delegate = AppDelegate()
        app.delegate = delegate
        app.setActivationPolicy(.accessory)
        app.run()
    }
}
#endif
