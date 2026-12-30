// The link to Atoll (the Mac's notch) over its JSON-RPC (AtollRPC.swift): a live activity with status and load
// while something runs, and a "Verso" tab with buttons (the web page atoll-panel.html, which talks to
// LocalServer). If interactive web content is off in Atoll, the tab shows status only.
// In Atoll: Settings → Extensions → enable extensions, live activities, notch experiences
// and (for the buttons) interactive web content.
import AppKit

/// The palette's colors on the notch (the same as in atoll-panel.css, [data-palette]).
extension Palette {
    var accent: NotchColor { .hex(self == .emberRed ? 0xFF8278 : 0xD6DFEA) }
    var muted: NotchColor { .hex(self == .emberRed ? 0xAD989E : 0x979DA5) }
}

extension NotchColor {
    static func hex(_ v: Int) -> NotchColor {
        .init(red: Double(v >> 16 & 0xFF) / 255, green: Double(v >> 8 & 0xFF) / 255, blue: Double(v & 0xFF) / 255)
    }
    static var brand: Self { Palette.current.accent }
    static var brandMuted: Self { Palette.current.muted }
    static let brandSuccess = hex(0x4ADE80), brandProcessing = hex(0x60A5FA)
}

@MainActor
final class AtollBridge {
    nonisolated static let atollID = "com.Ebullioscopic.Atoll"

    let client = AtollRPC()
    // For good, like the bundle ID: Atoll keeps the last tab of every ID, so after a change the old one stays next to the new.
    let activityID = "verso-status"
    let tabID = "verso-tab"

    /// The HTML of the tab with buttons; appears once LocalServer has a port.
    var panelHTML: String?
    /// What's wrong with Atoll — a line in the menu (nil — all fine).
    private(set) var problem: String? { didSet { if problem != oldValue { onProblemChange?() } } }
    var onProblemChange: (() -> Void)?
    /// The tab with buttons is in Atoll and all is fine — the menu bar icon may hide.
    private(set) var healthy = false { didSet { if healthy != oldValue { onProblemChange?() } } }

    /// Switched by AtollIntegration; off by default like every integration.
    var enabled = false
    var installed: Bool { client.isAtollInstalled }
    var running: Bool { !NSRunningApplication.runningApplications(withBundleIdentifier: Self.atollID).isEmpty }

    private enum TabMode { case none, web, native }
    private var tabMode = TabMode.none
    private var shownHTML: String?               // the page currently set in Atoll
    private var lastTab: NotchTab?
    private var lastActivity: NotchActivity?
    private var syncing = false
    private var webRejected = false, nativeRejected = false
    private var webRetryAfter = Date.distantPast, nativeRetryAfter = Date.distantPast
    private var pending: DeckSnapshot?
    /// Atoll remembers the activity of the previous launch (or from before its restart) — remove it once explicitly
    private var staleChecked = false

    init() {
        // Atoll was restarted — everything of ours is gone, show it again
        NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didLaunchApplicationNotification, object: nil, queue: .main
        ) { [weak self] n in
            guard (n.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication)?.bundleIdentifier == Self.atollID else { return }
            MainActor.assumeIsolated {
                self?.forget()
                self?.client.reset()
                DispatchQueue.main.asyncAfter(deadline: .now() + 3) { self?.resync() }
            }
        }
        NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didTerminateApplicationNotification, object: nil, queue: .main
        ) { [weak self] n in
            guard (n.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication)?.bundleIdentifier == Self.atollID else { return }
            MainActor.assumeIsolated { self?.forget(); self?.client.reset() }
        }
        client.onNotchExperienceDismiss(experienceID: tabID) { [weak self] in
            DispatchQueue.main.async { self?.tabMode = .none; self?.lastTab = nil; self?.healthy = false }
        }
        client.onActivityDismiss(activityID: activityID) { [weak self] in
            DispatchQueue.main.async { self?.lastActivity = nil }
        }
    }

    private var last = DeckSnapshot()
    private func forget() {
        healthy = false
        staleChecked = false
        tabMode = .none; lastTab = nil; lastActivity = nil
        webRetryAfter = .distantPast; nativeRetryAfter = .distantPast
    }
    private func resync() { sync(last) }

    /// Bring the notch up to the current state. Call on the main thread on any change.
    func sync(_ snap: DeckSnapshot) {
        last = snap
        if syncing { pending = snap; return }
        syncing = true
        Task { @MainActor in
            await self.apply(snap)
            self.syncing = false
            if let p = self.pending {
                self.pending = nil
                self.sync(p)
            }
        }
    }

    /// Keep the notch open while our "⋯" menu is shown over the tab. Returns whether a hold was sent:
    /// the release must go out regardless of what changed while the menu was open.
    @discardableResult
    func holdNotchOpen(_ on: Bool) -> Bool {
        guard !on || (tabMode == .web && running) else { return false }
        client.setNotchAutoCloseSuppressed(experienceID: tabID, on)
        return true
    }

    /// Remove everything from the notch (the app quits). The tab cannot launch the app: Atoll's web content
    /// reaches only http(s)://localhost, and without the app nobody listens there.
    func shutdown(then done: @escaping () -> Void) {
        guard running, tabMode != .none || lastActivity != nil else { done(); return }
        Task { @MainActor in
            try? await self.client.dismissLiveActivity(activityID: self.activityID)
            try? await self.client.dismissNotchExperience(experienceID: self.tabID)
            done()
        }
    }

    @MainActor
    private func apply(_ snap: DeckSnapshot) async {
        let (state, stats, busy) = (snap.state, snap.stats, snap.busy)
        guard enabled, installed else {
            if tabMode != .none || lastActivity != nil {
                try? await client.dismissLiveActivity(activityID: activityID)
                try? await client.dismissNotchExperience(experienceID: tabID)
                forget()
            }
            problem = nil
            healthy = false
            return
        }
        guard running else { forget(); problem = L("atoll.notRunning"); return }

        do {
            if !(try await client.checkAuthorization()) {
                guard try await client.requestAuthorization() else {
                    problem = L("atoll.authorize")
                    healthy = false
                    return
                }
            }
        } catch {
            NSLog("Verso: Atoll authorization: \(error.localizedDescription)")
            problem = L("atoll.problem", error.localizedDescription)
            healthy = false
            return
        }

        var issues: [String] = []

        // The tab with buttons; if refused — a status-only tab. Refusals are retried at most once a minute.
        if tabMode != .web, let html = panelHTML, Date() >= webRetryAfter {
            do {
                try await client.presentNotchExperience(webTab(html))
                tabMode = .web
                shownHTML = html
                lastTab = nil
                webRejected = false
            } catch {
                NSLog("Verso: Atoll web tab: \(error.localizedDescription)")
                webRejected = true
                webRetryAfter = Date().addingTimeInterval(60)
            }
        }
        // the palette changed — update the page and the icon colour; if that fails it's fine, the page also reads the palette from /state
        if tabMode == .web, let html = panelHTML, html != shownHTML {
            do { try await client.updateNotchExperience(webTab(html)) }
            catch { NSLog("Verso: Atoll web tab update: \(error.localizedDescription)") }
            shownHTML = html
        }
        if webRejected { issues.append(L("atoll.enableWeb")) }
        if tabMode != .web, Date() >= nativeRetryAfter {
            let tab = nativeTab(state: state, stats: stats, busy: busy)
            if tab != lastTab {
                do {
                    if tabMode == .native { try await client.updateNotchExperience(tab) }
                    else { try await client.presentNotchExperience(tab) }
                    tabMode = .native
                    lastTab = tab
                    nativeRejected = false
                } catch {
                    NSLog("Verso: Atoll tab: \(error.localizedDescription)")
                    tabMode = .none
                    lastTab = nil
                    nativeRejected = true
                    nativeRetryAfter = Date().addingTimeInterval(60)
                }
            }
        }
        if nativeRejected && tabMode == .none { issues.append(L("atoll.enableNotch")) }

        // Live activity — while something runs or an action is in progress
        var want = activity(snap)
        if want == nil && lastActivity == nil && !staleChecked {
            try? await client.dismissLiveActivity(activityID: activityID)
        }
        staleChecked = true
        if want != lastActivity {
            do {
                if let w = want {
                    do { try await showActivity(w) }
                    catch where snap.done?.icon != nil {
                        // Atoll refused the thumbnail — the same with an icon
                        NSLog("Verso: Atoll image icon: \(error.localizedDescription)")
                        var plain = snap; plain.done?.icon = nil
                        want = activity(plain)
                        if let w2 = want { try await showActivity(w2) }
                    }
                } else {
                    try await client.dismissLiveActivity(activityID: activityID)
                }
                lastActivity = want
            } catch {
                NSLog("Verso: Atoll live activity: \(error.localizedDescription)")
                lastActivity = nil
                if want != nil { issues.append(L("atoll.enableLive")) }
            }
        }

        problem = issues.isEmpty ? nil : L("atoll.problem", issues.joined(separator: ", "))
        healthy = problem == nil && tabMode == .web
    }

    private func showActivity(_ d: NotchActivity) async throws {
        if lastActivity == nil { try await client.presentLiveActivity(d) }
        else { try await client.updateLiveActivity(d) }
    }

    // MARK: descriptors for Atoll

    /// The height of the web content (atoll-panel.html is laid out for it).
    private let webHeight = 224.0

    private func webTab(_ html: String) -> NotchTab {
        NotchTab(
            id: tabID,
            accentColor: .brand,
            tab: .init(
                // Atoll's tab height includes its strip of tab icons (~44 pt) — it must exceed the web content's
                // height (webContent below, Atoll doesn't shrink it), otherwise the bottom of the panel is cut off.
                // Atoll clamps it to 200…332 (openNotchSize + statsAdditionalRowHeight).
                // 52, not more: the rest of Atoll's own background shows as a strip under the panel (2026-12-17: 56 left 4 pt).
                preferredHeight: webHeight + 52,
                // The web content's background is black like the notch; the page itself draws the rounded panel like Atoll's tabs
                // (atoll-panel.html): Atoll's rounding (SwiftUI clipShape) may not apply to a WKWebView.
                // The height is no more than Atoll gives the tab (~250 pt), otherwise the bottom is cut and the corners are square.
                webContent: .init(html: html, preferredHeight: webHeight),
                allowWebInteraction: true,
                contentLayout: "contentOnly"
            )
        )
    }

    private func headline(state: PCState?, busy: String?) -> String {
        if let busy { return busy }
        guard let s = state else { return L("status.checking") }
        if !s.reachable { return L("status.unreachable") }
        if s.chatRunning { return s.chatLabel }
        if s.imagesOn, let e = s.images { return e.title }
        return L("status.allOff")
    }

    private func nativeTab(state: PCState?, stats: PCStats?, busy: String?) -> NotchTab {
        var sections = [NotchTab.Section(
            title: headline(state: state, busy: busy),
            subtitle: state?.server == true ? L("tab.serverMode") : nil,
            elements: [.text(L("tab.buttonsHint"), font: NotchFont(size: 11), color: .brandMuted)]
        )]
        if let st = stats {
            let digits = NotchFont(size: 12, isMonospacedDigit: true)
            sections.append(NotchTab.Section(
                title: L("tab.load"),
                elements: [
                    .text(st.gpuLine, font: digits),
                    .progress(.bar(), value: st.vramFraction, color: .brand),
                    .text(st.cpuLine, font: digits),
                    .progress(.bar(), value: st.memTotal > 0 ? st.memUsed / st.memTotal : 0, color: .brand),
                ]
            ))
        }
        return NotchTab(
            id: tabID, accentColor: .brand,
            tab: .init(sections: sections)
        )
    }

    private func activity(_ snap: DeckSnapshot) -> NotchActivity? {
        let s = snap.state ?? PCState()
        let leading: NotchIcon, color: NotchColor, ring: Double?
        if let done = snap.done, snap.busy == nil {
            // the image is ready: a thumbnail on the left
            leading = done.icon.map { .image(data: $0, size: CGSize(width: 22, height: 22), cornerRadius: 5) }
                ?? .symbol(name: "checkmark.circle.fill", size: 15, weight: "semibold")
            color = .brandSuccess
            ring = nil
        } else if snap.busy != nil {
            // an action: its icon and a blue ring by the expected time
            leading = .symbol(name: snap.busyIcon ?? "hourglass", size: 15, weight: "semibold")
            color = .brandProcessing
            ring = snap.progress ?? 0
        } else if (s.chatRunning || s.imagesOn) && snap.hot, let st = snap.stats {
            // a model runs and the GPU is busy: the engine's symbol and a ring of the GPU load (5 % steps)
            leading = .symbol(name: s.chatRunning ? DeckSymbols.chat : DeckSymbols.images, size: 15, weight: "semibold")
            color = .brand
            ring = Double((st.gpu + 2) / 5 * 5) / 100
        } else {
            return nil   // idle — don't occupy the notch
        }
        let title = snap.busy == nil ? snap.done?.title : nil
        return NotchActivity(
            id: activityID,
            title: title ?? headline(state: snap.state, busy: snap.busy),
            leadingIcon: leading,
            progressIndicator: ring == nil ? nil : .ring(diameter: 18, strokeWidth: 3, color: color),
            progress: ring ?? 0,
            accentColor: color
        )
    }
}
