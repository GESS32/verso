import AppKit

/// OpenIDEA (an IDE) reads its custom ACP agents from "~/Library/Application Support/ai.l0ng.openidea/agents/<id>.toml".
/// Switching this on writes one file per agent integration that is on — `verso-pi.toml`, `verso-opencode.toml` — each
/// running its agent through `openidea-acp.py` (in the app bundle's Resources) with the agent's id, so OpenIDEA's
/// Session Info shows the context breakdown. Switching an agent off removes its file again. OpenIDEA does not watch
/// the folder: it has to be restarted (the about text says so).
@MainActor final class OpenIDEAIntegration: DeckIntegration {
    let id = "openidea"

    private(set) var problem: String?

    /// The first line of a file we wrote: anything else in `agents/` is left alone.
    private static let marker = "# Written by Verso Deck (integration \"openidea\"); switching it off removes this file."

    /// OpenIDEA's own folder, there or not.
    private var support: URL {
        URL(fileURLWithPath: ("~/Library/Application Support/ai.l0ng.openidea" as NSString).expandingTildeInPath,
            isDirectory: true)
    }

    private var agentsFolder: URL { support.appendingPathComponent("agents", isDirectory: true) }

    /// The agents added to OpenIDEA: the integration whose switch decides about it, its file, and its name there.
    private static let agents: [(id: String, file: String, name: String)] = [
        ("pi", "verso-pi.toml", "pi · Verso"),
        ("opencode", "verso-opencode.toml", "OpenCode · Verso"),
    ]

    /// The agent is worth offering only where OpenIDEA keeps its folder.
    var installed: Bool {
        var isDir: ObjCBool = false
        return FileManager.default.fileExists(atPath: support.path, isDirectory: &isDir) && isDir.boolValue
    }

    func start(_ deck: AppDelegate) { sync(deck) }

    func integrationsChanged(_ deck: AppDelegate) { sync(deck) }

    func stop(_ deck: AppDelegate) {
        for agent in Self.agents { remove(agent) }
        setProblem(nil, deck)
    }

    /// Writes the file of every agent whose integration is on and removes the file of every agent whose is off.
    /// A file whose first line is not our marker is someone else's and is never touched, on or off.
    private func sync(_ deck: AppDelegate) {
        guard let script = Bundle.main.path(forResource: "openidea-acp", ofType: "py") else {
            NSLog("Verso: openidea: openidea-acp.py is missing from the app bundle's Resources")
            setProblem(L("integration.openidea.failed"), deck)
            return
        }
        let fm = FileManager.default
        var taken: String?
        do {
            if !fm.fileExists(atPath: agentsFolder.path) {
                try fm.createDirectory(at: agentsFolder, withIntermediateDirectories: true)
            }
            for agent in Self.agents {
                let file = agentsFolder.appendingPathComponent(agent.file)
                if deck.integrations.isOn(agent.id) {
                    if let first = firstLine(of: file), first != Self.marker {
                        if taken == nil { taken = agent.file }
                        continue
                    }
                    try Data((contents(agent: agent, script: script) + "\n").utf8).write(to: file, options: .atomic)
                } else if let first = firstLine(of: file), first == Self.marker {
                    try fm.removeItem(at: file)
                }
            }
        } catch {
            NSLog("Verso: openidea: cannot write into \(agentsFolder.path): \(error.localizedDescription)")
            setProblem(L("integration.openidea.failed"), deck)
            return
        }
        report(deck, taken: taken)
    }

    /// Removes the file of one agent, but only the one we wrote.
    private func remove(_ agent: (id: String, file: String, name: String)) {
        let file = agentsFolder.appendingPathComponent(agent.file)
        if let first = firstLine(of: file), first == Self.marker {
            do {
                try FileManager.default.removeItem(at: file)
            } catch {
                NSLog("Verso: openidea: cannot remove \(file.path): \(error.localizedDescription)")
            }
        }
    }

    /// The first problem that applies to the files as they are now; nil — fine.
    private func report(_ deck: AppDelegate, taken: String?) {
        if let taken = taken {
            setProblem(L("integration.openidea.taken", taken), deck)
            return
        }
        // The file is still written without it: the wrapper finds pi-acp at run time.
        if deck.integrations.isOn("pi") {
            var isDir: ObjCBool = false
            let toolsFolder = agentsFolder.appendingPathComponent("tools/pi-acp", isDirectory: true)
            if !(FileManager.default.fileExists(atPath: toolsFolder.path, isDirectory: &isDir) && isDir.boolValue) {
                setProblem(L("integration.openidea.nopi"), deck)
                return
            }
        }
        if !deck.integrations.isOn("pi") && !deck.integrations.isOn("opencode") {
            setProblem(L("integration.openidea.none"), deck)
            return
        }
        setProblem(nil, deck)
    }

    /// The TOML, nothing else: OpenIDEA parses it with `deny_unknown_fields`.
    private func contents(agent: (id: String, file: String, name: String), script: String) -> String {
        var text = """
        \(Self.marker)
        name = \(Self.quote(agent.name))
        command = \(Self.quote("/usr/bin/python3"))
        args = [\(Self.quote("-I")), \(Self.quote(script)), \(Self.quote(agent.id))]
        """
        // Agent icons arrived in OpenIDEA 0.1.62; an older one rejects unknown keys and skips the whole agent.
        if Self.supportsIcons, let icon = Bundle.main.path(forResource: "openidea-\(agent.id)", ofType: "svg") {
            text += "\nicon = \(Self.quote(icon))"
            if let dark = Bundle.main.path(forResource: "openidea-\(agent.id)-dark", ofType: "svg") {
                text += "\niconDark = \(Self.quote(dark))"
            }
        }
        return text
    }

    /// The installed OpenIDEA is 0.1.62 or newer (`0.1.62-nightly.…` counts); unknown app or version — no.
    private static var supportsIcons: Bool {
        guard let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "ai.l0ng.openidea"),
              let version = Bundle(url: url)?.infoDictionary?["CFBundleShortVersionString"] as? String else { return false }
        var parts: [Int] = []
        for piece in version.split(separator: "-", maxSplits: 1)[0].split(separator: ".") {
            guard let n = Int(piece) else { break }
            parts.append(n)
        }
        guard !parts.isEmpty else { return false }
        let need = [0, 1, 62]
        for i in 0..<need.count {
            let have = i < parts.count ? parts[i] : 0
            if have != need[i] { return have > need[i] }
        }
        return true
    }

    /// A TOML basic string: backslash, double quote and control characters are escaped.
    private static func quote(_ text: String) -> String {
        var out = "\""
        for scalar in text.unicodeScalars {
            switch scalar {
            case "\\": out += "\\\\"
            case "\"": out += "\\\""
            case "\n": out += "\\n"
            case "\t": out += "\\t"
            case "\r": out += "\\r"
            default:
                if scalar.value < 0x20 || scalar.value == 0x7f {
                    out += String(format: "\\u%04X", scalar.value)
                } else {
                    out.unicodeScalars.append(scalar)
                }
            }
        }
        return out + "\""
    }

    private func firstLine(of file: URL) -> String? {
        guard let data = FileManager.default.contents(atPath: file.path) else { return nil }
        var text = String(decoding: data, as: UTF8.self)
        if let end = text.firstIndex(of: "\n") { text = String(text[text.startIndex..<end]) }
        return text.trimmingCharacters(in: .whitespaces)
    }

    /// Settings reads the problem without a deck in hand, so a changed value is announced.
    private func setProblem(_ text: String?, _ deck: AppDelegate) {
        guard problem != text else { return }
        problem = text
        deck.integrations.problemChanged()
    }

    /// No stationChanged/profileChanged: the wrapper reads pi's config live.
}
