import AppKit
import SwiftUI
import ServiceManagement

extension AppDelegate {
    func showSettings() {
        if settingsWindow == nil {
            let window = NSWindow(contentRect: .zero, styleMask: [.titled, .closable], backing: .buffered, defer: false)
            window.title = L("deck.settings")
            window.isReleasedWhenClosed = false
            window.setFrameAutosaveName("DeckSettings")
            settingsWindow = window
        }
        guard let window = settingsWindow else { return }
        let content = NSHostingView(rootView: DeckSettings(app: self))
        window.contentView = content
        window.setContentSize(content.fittingSize)
        if !window.isVisible { window.center() }
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        keepSettingsOnScreen()
    }

    /// The window grows downwards with its rows: moved up when its end would be below the screen.
    func keepSettingsOnScreen() {
        guard let window = settingsWindow, let room = window.screen?.visibleFrame else { return }
        let y = max(room.minY, min(window.frame.minY, room.maxY - window.frame.height))
        if y != window.frame.minY { window.setFrameOrigin(NSPoint(x: window.frame.minX, y: y)) }
    }
}

/// `@State` itself is a macro since the SDK of macOS 27, and its plugin comes only with Xcode: with the Command Line
/// Tools, as Homebrew builds Deck, it does not compile. Through another name this is the property wrapper it always was.
typealias ViewState = SwiftUI.State

@MainActor
private struct DeckSettings: View {
    unowned let app: AppDelegate
    @ViewState private var login: Bool
    @ViewState private var hide: Bool
    @ViewState private var palette = Palette.current
    @AppStorage("deckMetrics") private var metrics = true
    @AppStorage("checkUpdates") private var checkUpdates = true
    @ViewState private var tick = 0   // redraw after a switch: switching one integration may switch others
    /// The station's tool groups for the agents, asked for once while the agents' section is shown.
    @ViewState private var catalog: VersoLlmCatalog?
    @ViewState private var catalogLoaded = false
    @ViewState private var catalogFailed = false

    init(app: AppDelegate) {
        self.app = app
        _login = ViewState(initialValue: SMAppService.mainApp.status == .enabled)
        _hide = ViewState(initialValue: app.hideIcon)
    }

    /// Worth showing only where an agent that would receive the tools is switched on.
    private var agentToolsShown: Bool { app.integrations.isOn("pi") || app.integrations.isOn("opencode") }

    /// The catalog is loaded once, for as long as the settings window stays open.
    private func loadCatalog() async {
        guard !catalogLoaded else { return }
        catalogLoaded = true
        guard let client = app.client else { catalogFailed = true; return }
        do { catalog = try await client.llm() } catch { catalogFailed = true }
    }

    /// A group is on when nothing was chosen yet (nil — all of them) or its id is among the chosen ones.
    private func agentGroupOn(_ id: String) -> Bool {
        guard let chosen = ChatProxy.agentGroups else { return true }
        return chosen.contains(id)
    }

    private func setAgentGroup(_ id: String, on: Bool) {
        ChatProxy.setAgentGroup(id, on: on, of: agentGroups)
        toolsSaved()
    }

    private func setAgentTool(_ group: VersoLlmCatalog.Group, _ name: String, on: Bool) {
        ChatProxy.setAgentTool(name, on: on, in: group, of: agentGroups)
        toolsSaved()
    }

    /// A tool is on while its name is not among those the agents chose to do without.
    private func agentToolOn(_ name: String) -> Bool {
        !ChatProxy.agentToolsOff.contains(name)
    }

    /// After any change the agents' configs are written with the new MCP url and the window redraws.
    private func toolsSaved() {
        app.integrations.agentToolsChanged(app)
        tick += 1
    }

    /// What a group gives the agents now: the titles of its tools that are on.
    private func groupTools(_ group: VersoLlmCatalog.Group) -> String {
        let titles = group.tools.filter { agentToolOn($0.name) }.map { $0.title }
        return titles.isEmpty ? group.id : titles.joined(separator: ", ")
    }

    /// Groups that are on and have more than one tool: only they get a row to choose the tools in.
    private var groupsWithTools: Int {
        agentGroups.filter { agentGroupOn($0.id) && $0.tools.count > 1 }.count
    }

    /// Height of the settings window: the base plus the room each shown row needs, but never more than the screen
    /// has: the form scrolls the rest.
    private var windowHeight: CGFloat {
        let base = app.integrations.surfaces.isEmpty ? CGFloat(280) : CGFloat(340)
        let installed = app.integrations.all.filter { $0.installed }.count
        let integrations = CGFloat(installed > 0 ? 60 : 0) + CGFloat(installed) * 70
            + CGFloat(18 * app.integrations.all.filter { $0.installed && ($0.problem ?? $0.note) != nil }.count)
        let groups = agentToolsShown ? CGFloat(60 + 50 * (catalog?.groups.count ?? 0)) : CGFloat(0)
        // a grouped Form scrolls by itself, so only the closed rows of the tools get room here: an opened
        // disclosure is scrolled inside the form, the window does not grow with it
        let disclosure = agentToolsShown ? CGFloat(22 * groupsWithTools) : CGFloat(0)
        let screen = (app.settingsWindow?.screen ?? NSScreen.main)?.visibleFrame.height ?? 800
        return min(base + integrations + groups + disclosure, screen - 60)   // 60: the title bar and some air
    }

    /// The station's tool groups for the agents; empty until the catalog arrives.
    private var agentGroups: [VersoLlmCatalog.Group] { catalog?.groups ?? [] }

    /// Which groups of the station's tools the agents get. Its own ViewBuilder keeps `body` small enough for
    /// the type-checker.
    @ViewBuilder
    private var agentToolsSection: some View {
        if agentToolsShown {
            Section(L("deck.agentTools")) {
                ForEach(agentGroups.map { $0.id }, id: \.self) { key in
                    if let g = agentGroups.first(where: { $0.id == key }) {
                        VStack(alignment: .leading, spacing: 4) {
                            Toggle(g.id, isOn: Binding(get: { agentGroupOn(g.id) }, set: {
                                setAgentGroup(g.id, on: $0)
                            }))
                            Text(groupTools(g)).font(.caption).foregroundStyle(.secondary)
                            if agentGroupOn(g.id) && g.tools.count > 1 {
                                DisclosureGroup(L("deck.agentTools.each")) {
                                    ForEach(g.tools.map { $0.name }, id: \.self) { name in
                                        Toggle(g.tools.first(where: { $0.name == name })?.title ?? name,
                                               isOn: Binding(get: { agentToolOn(name) }, set: {
                                                   setAgentTool(g, name, on: $0)
                                               }))
                                    }
                                }
                            }
                        }
                    }
                }
                if catalog == nil {
                    Text(catalogFailed ? L("deck.agentTools.unavailable") : L("deck.agentTools.loading"))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                } else {
                    Text(L("deck.agentTools.about")).font(.caption).foregroundStyle(.secondary)
                }
            }
            .task { await loadCatalog() }
        }
    }

    var body: some View {
        Form {
            Section("Verso Deck") {
                Toggle(L("menu.login"), isOn: Binding(get: { login }, set: { _ in
                    app.toggleLogin()
                    login = SMAppService.mainApp.status == .enabled
                }))
                Toggle(L("deck.metrics"), isOn: Binding(get: { metrics }, set: {
                    metrics = $0
                    app.rebuild()
                }))
                Toggle(L("deck.checkUpdates"), isOn: Binding(get: { checkUpdates }, set: {
                    checkUpdates = $0
                    app.nextUpdateCheck = .distantPast
                    app.checkDeckUpdate()
                    app.rebuild()
                }))
                Picker(L("menu.palette"), selection: Binding(get: { palette }, set: {
                    palette = $0
                    app.choosePalette($0)
                })) {
                    ForEach(Palette.allCases, id: \.self) { Text($0.title).tag($0) }
                }
            }
            let _ = tick
            let offered = app.integrations.all.filter { $0.installed }
            if !offered.isEmpty {
                Section(L("deck.integrations")) {
                    ForEach(offered.map { $0.id }, id: \.self) { key in
                        if let i = offered.first(where: { $0.id == key }) {
                            VStack(alignment: .leading, spacing: 4) {
                                Toggle(Integrations.title(key), isOn: Binding(get: { app.integrations.isOn(key) }, set: {
                                    app.integrations.set(key, on: $0, app)
                                    tick += 1
                                }))
                                Text(Integrations.about(key)).font(.caption).foregroundStyle(.secondary)
                                if let problem = i.problem {
                                    Text(problem).font(.caption).foregroundStyle(.red)
                                } else if let note = i.note {
                                    Label(note, systemImage: "clock").font(.caption)
                                }
                            }
                            if i is DeckSurface, app.integrations.isOn(key) {
                                Toggle(L("menu.hideIcon"), isOn: Binding(get: { hide }, set: {
                                    hide = $0
                                    app.setHideIcon($0)
                                }))
                            }
                        }
                    }
                }
            }
            agentToolsSection
        }
        .formStyle(.grouped)
        .onReceive(NotificationCenter.default.publisher(for: Integrations.changedNotification)) { _ in tick += 1 }
        .frame(width: 440, height: windowHeight)
        .onChange(of: windowHeight) { _ in DispatchQueue.main.async { app.keepSettingsOnScreen() } }
    }
}
