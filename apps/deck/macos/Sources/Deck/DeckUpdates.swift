import AppKit

/// Newer versions of Deck and of the station. The station looks for its own (`/status`); Deck asks GitHub once a day
/// for the releases of Deck. Whatever installed a program updates it: apt on the station, which the station starts itself
/// if it is allowed to, or the user in a terminal over SSH; Homebrew for Deck, by a command for the user. For the rest the page of the release opens.
enum DeckUpdates {
    static let releases = URL(string: "https://api.github.com/repos/GESS32/verso/releases?per_page=30")!
    static let command = "brew upgrade gess32/tap/verso-deck"
    static let aptCommand = "sudo apt-get update && sudo apt-get install --only-upgrade verso-station"
    /// For the user of the SSH session, who has to be the one the station runs as.
    static let allowCommand = "sudo systemctl enable --now \"verso-station-upgrade@$USER.socket\""

    static var enabled: Bool {
        get { UserDefaults.standard.object(forKey: "checkUpdates") as? Bool ?? true }
        set { UserDefaults.standard.set(newValue, forKey: "checkUpdates") }
    }

    /// With the stage of a prerelease: `0.1.0-rc.1`
    static var current: String {
        let info = Bundle.main.infoDictionary
        return (info?["VersoVersion"] ?? info?["CFBundleShortVersionString"]) as? String ?? ""
    }

    static func fromHomebrew(_ app: URL) -> Bool {
        app.resolvingSymlinksInPath().path.contains("/Cellar/verso-deck/")
    }

    /// The newest `deck-v1.2.3` above `current`. A tag that names a stage (`-beta.1`) is passed over. GitHub's own
    /// prerelease mark is not looked at: every release of Deck has it until the app is signed.
    static func newest(in data: Data, above current: String) -> NewVersion? {
        struct Release: Decodable { let tag_name: String; let html_url: String; let draft: Bool? }
        // a prerelease is older than the release of the same numbers
        let stage = current.contains("-")
        guard let own = numbers(String(current.prefix { $0 != "-" })), let list = try? JSONDecoder().decode([Release].self, from: data) else { return nil }
        var best: (numbers: [Int], found: NewVersion)?
        for r in list where r.draft != true && r.tag_name.hasPrefix("deck-v") {
            let version = String(r.tag_name.dropFirst("deck-v".count))
            guard let n = numbers(version), own.lexicographicallyPrecedes(n) || (stage && own == n),
                  best.map({ $0.numbers.lexicographicallyPrecedes(n) }) ?? true else { continue }
            best = (n, NewVersion(version: version, url: r.html_url))
        }
        return best?.found
    }

    private static func numbers(_ version: String) -> [Int]? {
        let parts = version.split(separator: ".", omittingEmptySubsequences: false).map { Int($0) }
        return parts.count == 3 && !parts.contains(nil) ? parts.compactMap { $0 } : nil
    }
}

extension AppDelegate {
    /// Called on every refresh: asks once a day, after a failure once an hour.
    func checkDeckUpdate() {
        guard DeckUpdates.enabled else { deckUpdate = nil; return }
        guard Date() >= nextUpdateCheck else { return }
        nextUpdateCheck = Date().addingTimeInterval(3600)
        Task {
            var request = URLRequest(url: DeckUpdates.releases, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 30)
            request.setValue("verso-deck/\(DeckUpdates.current)", forHTTPHeaderField: "User-Agent")
            guard let (data, response) = try? await URLSession.shared.data(for: request),
                  (response as? HTTPURLResponse)?.statusCode == 200, DeckUpdates.enabled else { return }
            nextUpdateCheck = Date().addingTimeInterval(24 * 3600)
            deckUpdate = DeckUpdates.newest(in: data, above: DeckUpdates.current)
            tellOnce(deckUpdate, "deck")
            rebuild()
        }
    }

    /// One notification for a version; after it the line in the menu is enough.
    func tellOnce(_ new: NewVersion?, _ what: String) {
        let key = "updateTold.\(what)"
        guard let new, UserDefaults.standard.string(forKey: key) != new.version else { return }
        UserDefaults.standard.set(new.version, forKey: key)
        notify(L("update.\(what)", new.version))
    }

    func addUpdates() {
        if stationByHand {
            addInfo(L("update.stationByHand"), "exclamationmark.triangle")
        } else if stationRestarts {
            addInfo(L("update.stationRestarts"), "arrow.triangle.2.circlepath")
        } else if stationUpdating {
            addInfo(L("update.stationRuns"), "arrow.down.circle")
        } else if let new = stationUpdate {
            add(L("update.station", new.version) + "…", "arrow.down.circle") {
                if new.one_step == true, self.state?.mayControl == true { self.askStation(new) }
                else if new.package_manager == "apt" { self.askTerminal(new) }
                else { self.openRelease(new) }
            }
        }
        if let new = deckUpdate {
            add(L("update.deck", new.version) + "…", "arrow.down.circle") {
                if DeckUpdates.fromHomebrew(Bundle.main.bundleURL) { self.askBrew(new) } else { self.openRelease(new) }
            }
        }
    }

    private func openRelease(_ new: NewVersion) {
        guard let url = URL(string: new.url), url.scheme == "https" else { return }
        NSWorkspace.shared.open(url)
    }

    private func askStation(_ new: NewVersion) {
        let asked = profile?.station   // another one may be chosen while the question is open
        ask(new, L("update.station", new.version), L("update.stationHow"), L("update.stationRun")) { _ in
            if asked == self.profile?.station { self.updateStation() }
        }
    }

    /// The box is about later updates; with the station already allowed, only this device lacks the right.
    private func askTerminal(_ new: NewVersion) {
        let asked = profile?.station
        ask(new, L("update.station", new.version), L("update.terminalHow"), L("update.terminalRun"),
            box: new.one_step == true ? nil : L("update.terminalAllow")) {
            if asked == self.profile?.station { self.updateStationInTerminal(allow: $0) }
        }
    }

    private func askBrew(_ new: NewVersion) {
        ask(new, L("update.deck", new.version), L("update.brew", DeckUpdates.command), L("update.copy")) { _ in
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(DeckUpdates.command, forType: .string)
        }
    }

    private func ask(_ new: NewVersion, _ title: String, _ text: String, _ button: String, box: String? = nil,
                     action: (_ boxOn: Bool) -> Void) {
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = text
        alert.addButton(withTitle: button)
        alert.addButton(withTitle: L("update.notes"))
        alert.addButton(withTitle: L("update.later"))
        if let box {
            alert.showsSuppressionButton = true
            alert.suppressionButton?.title = box
        }
        NSApp.activate(ignoringOtherApps: true)
        switch alert.runModal() {
        case .alertFirstButtonReturn: action(alert.suppressionButton?.state == .on)
        case .alertSecondButtonReturn: openRelease(new)
        default: break
        }
    }
}
