// Verso client of the menu bar app: the station's state, load and controls over the public API (HTTPS with the
// server's key pinned). The connection profile is the one of Verso CLI (~/.config/verso/config.json), so the
// CLI and the app share a pairing. The key check itself is shared/swift/VersoTrust.swift, the same file as in the iOS app, compiled in by build-app.sh.
import Foundation
import Network

// MARK: - models (`GET /api/v1/station`, docs/architecture.md)

// Only what the contract requires (shared/api/openapi.json) is required here: an optional list the station leaves out is
// empty, so a leaner station still gets its menu.
struct Station: Decodable, Equatable {
    let controllable: Bool
    let engines: [Engine]
    let actions: [Action]
    /// The groups the actions belong to, named by the station for this language
    let groups: [Group]?
    let busy: String?
    /// Other programs holding GPU memory (a container, a desktop app); the station does not stop them
    let gpu_others: [String]?

    enum CodingKeys: String, CodingKey { case controllable, engines, actions, groups, busy, gpu_others }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        controllable = try c.decode(Bool.self, forKey: .controllable)
        engines = try c.decode([Engine].self, forKey: .engines)
        actions = try c.decodeIfPresent([Action].self, forKey: .actions) ?? []
        groups = try c.decodeIfPresent([Group].self, forKey: .groups)
        busy = try c.decodeIfPresent(String.self, forKey: .busy)
        gpu_others = try c.decodeIfPresent([String].self, forKey: .gpu_others)
    }

    struct Group: Decodable, Equatable {
        let title: String
    }

    struct Engine: Decodable, Equatable {
        let engine_id: String
        let title: String
        let kind: String
        let state: String
        let preset: String?
        let presets: [Preset]
        let detail: String?
        /// What stopping it cuts off, in the station's words
        let stop_confirm: String?
        /// The last answer of a running chat engine
        let speed: Speed?
        var running: Bool { state == "running" }
        var starting: Bool { state == "starting" }
        /// Running or starting. `unknown` (the station could not tell) and any state the app does not know yet count
        /// as off, as in the station's tray: a stop button for an engine that may not run would mislead.
        var on: Bool { running || starting }

        enum CodingKeys: String, CodingKey { case engine_id, title, kind, state, preset, presets, detail, stop_confirm, speed }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            engine_id = try c.decode(String.self, forKey: .engine_id)
            title = try c.decode(String.self, forKey: .title)
            kind = try c.decode(String.self, forKey: .kind)
            state = try c.decode(String.self, forKey: .state)
            preset = try c.decodeIfPresent(String.self, forKey: .preset)
            presets = try c.decodeIfPresent([Preset].self, forKey: .presets) ?? []
            detail = try c.decodeIfPresent(String.self, forKey: .detail)
            stop_confirm = try c.decodeIfPresent(String.self, forKey: .stop_confirm)
            speed = try c.decodeIfPresent(Speed.self, forKey: .speed)
        }
        func presetTitle(_ id: String?) -> String? { id.map { id in presets.first { $0.preset_id == id }?.title ?? id } }
    }
    struct Speed: Decodable, Equatable {
        let tokens_per_second: Double
        let tokens: Int
        let prompt_tokens: Int?
        let read_tokens: Int?
        let read_tokens_per_second: Double?
    }
    struct Preset: Decodable, Equatable {
        let preset_id: String
        let title: String
        let detail: String?
        /// The mode action (`mode.server`) that must be active to start it
        let requires_mode: String?
    }
    struct Action: Decodable, Equatable {
        let action_id: String
        let title: String
        let detail: String?
        /// The question to ask before it, in the station's words
        let confirm: String?
        let group: String?
        let active: Bool?
    }

    func engine(kind: String) -> Engine? { engines.first { $0.kind == kind } }
    func action(_ id: String) -> Action? { actions.first { $0.action_id == id } }
}

/// A release newer than what runs.
struct NewVersion: Decodable, Equatable {
    let version: String
    let url: String
    /// What installs it on the station, "apt" for one; nil — by hand, from the page.
    var package_manager: String? = nil
    /// The station installs it by itself, once asked to.
    var one_step: Bool? = nil
}

/// An update of the station: it runs, has failed or, with neither, is installed.
struct StationUpdate: Decodable {
    let running: Bool
    let error: String?
}

struct VersoStatus: Decodable {
    let server_version: String
    let update_available: NewVersion?
    /// The new version is already installed: the station finishes the running jobs and restarts.
    let restart_pending: Bool?
    /// It will not: somebody has to restart it on the station.
    let restart_by_hand: Bool?
    let update: StationUpdate?
}

struct VersoMe: Decodable {
    struct Device: Decodable { let device_id: String }
    /// Absent for the tokens in the station's own files
    let device: Device?
    let permissions: [String]
    /// How devices reach the station now: the profile learns the ones added after its pairing
    let addresses: [String]?
    /// A private network the station is on (Tailscale and the like), and what to turn on here to reach it
    struct Network: Decodable, Equatable {
        let network_id: String
        let title: String
        /// Empty while the network is on but down for a while
        let addresses: [String]
        /// In the language the deck asked for
        let hint: String?

        init(network_id: String, title: String, addresses: [String], hint: String? = nil) {
            self.network_id = network_id; self.title = title; self.addresses = addresses; self.hint = hint
        }
    }
    /// The networks that are on now; nil — an older station, which knows nothing and must forget nothing
    let networks: [Network]?
}

struct VersoRun: Decodable {
    let run_id: String
    let tool_id: String?
    /// The pipeline it is a step of
    let pipeline_id: String?
    let status: String
    let error: Problem?
    let artifacts: [Artifact]?
    let finished_at: String?
    let input: Input?
    /// Of the input only what names the run for a person: its longest text, such as the prompt or the address
    struct Input: Decodable {
        let text: String?
        private struct Key: CodingKey {
            let stringValue: String
            var intValue: Int? { nil }
            init?(stringValue: String) { self.stringValue = stringValue }
            init?(intValue: Int) { nil }
        }
        init(from decoder: Decoder) {
            let fields = try? decoder.container(keyedBy: Key.self)
            text = (fields?.allKeys ?? []).compactMap { try? fields?.decode(String.self, forKey: $0) }
                .filter { $0.count > 3 }.max { ($0.count, $0) < ($1.count, $1) }
        }
    }
    /// Why a queued run waits, e.g. `engine_switch_needed`: its engine would stop other work and nobody agreed
    let wait_reason: String?
    /// The same in a sentence
    let wait_summary: String?
    struct Progress: Decodable { let value: Double }
    let progress: Progress?
    /// How long the station expects it to take
    struct Estimate: Decodable {
        let seconds: Double?
        let finishes_at: String?
        let at_least: Bool?

        /// Time left, "≈ 5 min"; nil when the station does not know it.
        var left: String? {
            guard at_least != true, let text = finishes_at,
                  let end = ISO8601DateFormatter().date(from: text), end.timeIntervalSinceNow >= 1 else { return nil }
            let seconds = end.timeIntervalSinceNow
            let units: Set<Duration.UnitsFormatStyle.Unit> = seconds < 60 ? [.seconds] : [.hours, .minutes]
            return "≈ " + Duration.seconds(seconds).formatted(.units(allowed: units, width: .abbreviated))
        }
    }
    let estimate: Estimate?
    struct Problem: Decodable {
        let code: String
        let message: String
        /// What happened in one sentence, when the station has one for the code
        let summary: String?
        var shown: String { summary ?? message }
    }
    struct Artifact: Decodable { let artifact_id: String; let name: String; let size: Int64; let media_type: String }
    var isFinal: Bool { ["succeeded", "failed", "cancelled"].contains(status) }
    /// Its engine would stop other work, and nobody has agreed yet.
    var needsConsent: Bool { status == "queued" && wait_reason == "engine_switch_needed" }
}

struct VersoPipeline: Decodable {
    let pipeline_id: String
    let name: String
    let status: String
    let estimate: VersoRun.Estimate?
    /// The started steps; the list of pipelines comes without them
    let nodes: [Node]?
    struct Node: Decodable { let run: VersoRun? }

    var isFinal: Bool { ["succeeded", "failed", "cancelled"].contains(status) }
    /// The steps that succeeded stay, the others start again.
    var canResume: Bool { ["failed", "cancelled"].contains(status) }
    /// A step waits for the consent to switch engines.
    var needsConsent: Bool {
        !isFinal && (nodes ?? []).contains { $0.run?.needsConsent == true }
    }
}

struct VersoTool {
    let tool_id: String
    let title: String
    let summary: String
    let available: Bool
    let reason: String?
    let schema: [String: Any]
    /// The fields of its result, each in the tool's words
    let results: [String: String]

    init?(_ json: [String: Any]) {
        guard let id = json["tool_id"] as? String else { return nil }
        tool_id = id
        title = json["title"] as? String ?? id
        summary = json["summary"] as? String ?? ""
        available = json["available"] as? Bool ?? false
        reason = json["unavailable_reason"] as? String
        schema = json["input_schema"] as? [String: Any] ?? [:]
        results = (json["output_schema"] as? [String: Any])?["result"] as? [String: String] ?? [:]
    }
}

/// `GET /api/v1/llm`: the tools the station offers to a chat, in the groups it names, and how to use them.
struct VersoLlmCatalog: Decodable, Equatable {
    let groups: [Group]
    /// The station's standing instructions for a model with these tools
    let instructions: String

    struct Group: Decodable, Equatable {
        let id: String
        /// Offered to a chat unless it asks otherwise
        let isDefault: Bool
        let tools: [Tool]

        enum CodingKeys: String, CodingKey {
            case id
            case isDefault = "default"
            case tools
        }
    }

    struct Tool: Decodable, Equatable {
        let name: String
        let title: String
        let description: String
    }
}

/// A failed request, with the text to show: the server's own explanation when it gave one.
struct VersoError: Error {
    enum Kind { case notConfigured, unreachable, keyChanged, unauthorized, confirmationRequired, server }
    let kind: Kind
    let code: String?
    let text: String
    var localizedDescription: String { text }
}

// MARK: - profile

/// A station profile of Verso CLI: addresses, the pinned key and the token file.
struct VersoProfile: Equatable {
    let name: String
    let urls: [String]
    let fingerprint: String?
    let token: String
    /// The same station whatever addresses it adds and whatever token this Mac has.
    var station: String { [name, urls.first ?? "", fingerprint ?? ""].joined(separator: "\n") }

    static var configURL: URL {
        let env = ProcessInfo.processInfo.environment
        if let file = env["VERSO_CONFIG"], !file.isEmpty { return URL(fileURLWithPath: file) }
        let dir = env["XDG_CONFIG_HOME"].flatMap { $0.isEmpty ? nil : $0 } ?? home + "/.config"
        return URL(fileURLWithPath: dir).appendingPathComponent("verso/config.json")
    }

    static func loadConfig() -> [String: Any] {
        guard let data = try? Data(contentsOf: configURL),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return [:] }
        return json
    }

    /// Profile names of the CLI, sorted.
    static func names() -> [String] {
        ((loadConfig()["profiles"] as? [String: Any])?.keys).map { $0.sorted() } ?? []
    }

    /// The profile whose first address is this one.
    static func name(of url: String) -> String? {
        (loadConfig()["profiles"] as? [String: [String: Any]])?.first { $0.value["url"] as? String == url }?.key
    }

    /// The profile chosen in the app's menu, otherwise the CLI's current one. nil — none, or it has no token.
    static func load() -> VersoProfile? {
        let config = loadConfig()
        guard let profiles = config["profiles"] as? [String: [String: Any]] else { return nil }
        let chosen = UserDefaults.standard.string(forKey: "versoProfile").flatMap { profiles[$0] == nil ? nil : $0 }
        guard let name = chosen ?? (config["current"] as? String) ?? profiles.keys.sorted().first,
              let p = profiles[name], let url = p["url"] as? String,
              let file = p["token_file"] as? String,
              let token = try? String(contentsOfFile: file, encoding: .utf8) else { return nil }
        return VersoProfile(name: name, urls: [url] + (p["more_urls"] as? [String] ?? []),
                            fingerprint: p["fingerprint"] as? String,
                            token: token.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    private static func id(of network: [String: Any]) -> String { network["network_id"] as? String ?? "" }
    private static func addresses(of network: [String: Any]) -> [String] { network["addresses"] as? [String] ?? [] }

    /// What `/me` makes of a profile: the addresses added, those a network that is off now took with it, and the
    /// networks as the station told them — each entry begins from the one saved, so the `hint` of the CLI and the
    /// keys Deck does not know stay. nil — nothing
    /// changed, so the file the CLI shares is left alone. Pure, so the rules can be checked.
    static func learned(_ profile: [String: Any], _ addresses: [String], networks: [VersoMe.Network]?) -> [String: Any]? {
        var p = profile
        guard let url = p["url"] as? String else { return nil }
        let trim = { (s: String) in s.hasSuffix("/") ? String(s.dropLast()) : s }
        var more = p["more_urls"] as? [String] ?? []
        var known = [url] + more
        var changed = false
        // The pinned key guards every address alike; a profile without one learns no https address
        for a in addresses where !known.map(trim).contains(trim(a)) && (p["fingerprint"] != nil || !a.hasPrefix("https://")) {
            known.append(a)
            changed = true
        }
        if changed { more = Array(known.dropFirst()); p["more_urls"] = more }
        let saved = p["networks"] as? [[String: Any]] ?? []
        // An older station says nothing of the networks: it knows nothing, and forgets nothing either
        if let networks {
            var claimed = Set(addresses.map(trim))
            for n in networks { claimed.formUnion(n.addresses.map(trim)) }
            var told: [[String: Any]] = []
            for n in networks {
                // from the entry the CLI has, so its `hint` and the keys Deck does not know are not erased
                let before = saved.first { Self.id(of: $0) == n.network_id } ?? [:]
                var entry = before
                entry["network_id"] = n.network_id
                entry["title"] = n.title
                // on, but down for a while: what it gave before stays until the station says otherwise
                entry["addresses"] = n.addresses.isEmpty ? Self.addresses(of: before) : n.addresses
                told.append(entry)
            }
            let kept = Set(told.flatMap { Self.addresses(of: $0) }.map(trim))
            // An address no network ever claimed may be one the user typed: only those the saved networks gave may go,
            // and never `url`, which names the profile (`VersoProfile.station`).
            let gone = Set(saved.flatMap { Self.addresses(of: $0) }.map(trim))
                .subtracting(kept).subtracting(claimed).filter { $0 != trim(url) }
            let rest = more.filter { !gone.contains(trim($0)) }
            if rest != more { p["more_urls"] = rest; changed = true }
            if !(told as NSArray).isEqual(to: saved) { p["networks"] = told; changed = true }
        }
        return changed ? p : nil
    }

    /// Learn `/me` into the profile of the CLI, which is shared with it, and write the file only when something
    /// changed: the addresses added, and those a network turned off took with it.
    @discardableResult
    static func learn(_ addresses: [String], networks: [VersoMe.Network]?, for name: String) -> (added: [String], forgotten: [String]) {
        var config = loadConfig()
        guard var profiles = config["profiles"] as? [String: Any], let p = profiles[name] as? [String: Any],
              let url = p["url"] as? String, let now = learned(p, addresses, networks: networks) else { return ([], []) }
        let trim = { (s: String) in s.hasSuffix("/") ? String(s.dropLast()) : s }
        let before = [url] + (p["more_urls"] as? [String] ?? [])
        let after = [url] + (now["more_urls"] as? [String] ?? [])
        let added = after.filter { !before.map(trim).contains(trim($0)) }
        let forgotten = before.filter { $0 != url && !after.map(trim).contains(trim($0)) }
        profiles[name] = now
        config["profiles"] = profiles
        guard let data = try? JSONSerialization.data(withJSONObject: config, options: [.prettyPrinted, .sortedKeys]),
              (try? (data + Data("\n".utf8)).write(to: configURL, options: .atomic)) != nil else { return ([], []) }
        return (added, forgotten)
    }

    /// The hints of the private networks of the last answer that had them, by profile: they say what to turn on here.
    /// An answer without the field leaves them; an empty list removes them.
    static func remember(_ networks: [VersoMe.Network]?, for name: String) {
        guard let networks else { return }
        let hints = networks.compactMap { $0.hint?.isEmpty == false ? $0.hint : nil }
        if hints.isEmpty { UserDefaults.standard.removeObject(forKey: "networkHints." + name) }
        else { UserDefaults.standard.set(hints, forKey: "networkHints." + name) }
    }

    static func hints(for name: String) -> [String] { UserDefaults.standard.stringArray(forKey: "networkHints." + name) ?? [] }

    /// Why no address answers, with what to do for each network under it — the station's own words, in its language.
    static func unreachable(_ why: String, for name: String) -> String { hints(for: name).reduce(why) { $0 + "\n" + $1 } }

    /// Save a paired station as a CLI profile: the token in a file only the owner reads, next to the settings.
    static func save(name: String, link: PairingLink, token: String) throws {
        let fm = FileManager.default
        let dir = configURL.deletingLastPathComponent()
        let tokens = dir.appendingPathComponent("tokens")
        try fm.createDirectory(at: tokens, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        let tokenFile = tokens.appendingPathComponent("token-mac-\(UUID().uuidString.prefix(8).lowercased())")
        guard fm.createFile(atPath: tokenFile.path, contents: Data((token + "\n").utf8), attributes: [.posixPermissions: 0o600])
        else { throw CocoaError(.fileWriteNoPermission) }
        var config = loadConfig()
        // a file that is there and cannot be read holds other profiles: writing over it would lose them
        if config.isEmpty, let size = try? fm.attributesOfItem(atPath: configURL.path)[.size] as? Int, size > 0 {
            try? fm.removeItem(at: tokenFile)
            throw VersoError(kind: .notConfigured, code: nil, text: L("pair.badConfig", configURL.path))
        }
        var profiles = config["profiles"] as? [String: Any] ?? [:]
        var profile: [String: Any] = ["url": link.urls[0], "token_file": tokenFile.path]
        if link.urls.count > 1 { profile["more_urls"] = Array(link.urls.dropFirst()) }
        if let f = link.fingerprint { profile["fingerprint"] = f }
        let old = (profiles[name] as? [String: Any])?["token_file"] as? String
        profiles[name] = profile
        config["profiles"] = profiles
        if config["current"] == nil { config["current"] = name }
        let data = try JSONSerialization.data(withJSONObject: config, options: [.prettyPrinted, .sortedKeys])
        try (data + Data("\n".utf8)).write(to: configURL, options: .atomic)
        // the token file of a profile this one replaces belongs to the app or `auth login`: it is ours to delete
        if let old, old.hasPrefix(tokens.path + "/") { try? fm.removeItem(atPath: old) }
        UserDefaults.standard.set(name, forKey: "versoProfile")
    }
}

/// `verso://pair?url=…&url=…&fingerprint=…&code=…` — what `verso devices pair` and the iOS app show.
struct PairingLink {
    let urls: [String]
    let fingerprint: String?
    let code: String

    init?(_ text: String) {
        guard let c = URLComponents(string: text.trimmingCharacters(in: .whitespacesAndNewlines)),
              c.scheme?.lowercased() == "verso", c.host?.lowercased() == "pair" else { return nil }
        let items = c.queryItems ?? []
        let urls = items.filter { $0.name == "url" }.compactMap(\.value).filter { !$0.isEmpty }
        guard !urls.isEmpty, let code = items.first(where: { $0.name == "code" })?.value, !code.isEmpty else { return nil }
        let typed = items.first { $0.name == "fingerprint" }?.value
        let fingerprint = typed.flatMap(VersoFingerprint.normalize)
        if typed != nil && fingerprint == nil { return nil }
        // HTTPS without a pinned key would trust any certificate a public authority issued: pairing links carry one
        if fingerprint == nil && urls.contains(where: { $0.lowercased().hasPrefix("https:") }) { return nil }
        self.urls = urls
        self.fingerprint = fingerprint
        self.code = code
    }
}

// MARK: - models (`GET /api/v1/load`, `GET /api/v1/requests`)

/// The busiest processes of the station's machine and who talks to its engines past Verso.
struct StationLoad: Decodable {
    struct Process: Decodable {
        let name: String
        /// Percent of one core: over 100 on several.
        let cpu_percent: Double
        let memory_bytes: Double
        let vram_bytes: Double?
        let engine_id: String?
        let run_id: String?
        /// The engine this process asks directly, without Verso.
        let client_of: String?
    }
    /// Connections to an engine whose process the station cannot see: another machine or another user.
    struct Other: Decodable {
        let address: String
        let engine_id: String
        let connections: Int
    }
    let processes: [Process]
    let other_clients: [Other]?
}

/// The journal of chat requests: metadata only, never the question or the answer.
struct ChatRequests: Decodable {
    struct Entry: Decodable {
        let created_at: String
        let device_name: String?
        let client: String?
        let model: String?
        let prompt_tokens: Int?
        let completion_tokens: Int?
        let duration_ms: Double
        /// `ok`, `cancelled` or `error`
        let outcome: String
    }
    let requests: [Entry]
}

// MARK: - client

/// Counts changes of the Mac's network (Wi-Fi, VPN). An address of the station chosen before the latest one is not
/// trusted: it may be out of reach now, and a request to it would hang instead of failing.
enum NetworkChanges {
    private static let lock = NSLock()
    private static var number = 0
    private static let monitor: NWPathMonitor = {
        let m = NWPathMonitor()
        m.pathUpdateHandler = { _ in happened() }
        m.start(queue: DispatchQueue(label: "verso.network"))
        return m
    }()

    static var count: Int {
        _ = monitor
        return lock.withLock { number }
    }

    static func happened() { lock.withLock { number += 1 } }
}

final class VersoClient: @unchecked Sendable {
    let urls: [String]
    let token: String
    /// `VersoProfile.station`
    private(set) var station: String?
    private let session: URLSession
    /// For `/station/stream` and `/events`: quiet for minutes between events, kept open by a comment every 15 s.
    private let streamSession: URLSession
    private let trust: VersoTrustDelegate?
    private let lock = NSLock()
    private var chosen: String?
    /// `NetworkChanges.count` when `chosen` answered
    private var chosenAt = 0

    init(urls: [String], fingerprint: String?, token: String) {
        self.urls = urls
        self.token = token
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 10
        // without a pinned key: the system's trust (a public certificate, or plain HTTP to a local server)
        trust = fingerprint.map { VersoTrustDelegate(pinned: $0) }
        session = URLSession(configuration: config, delegate: trust, delegateQueue: nil)
        let stream = URLSessionConfiguration.ephemeral
        stream.timeoutIntervalForRequest = 60
        stream.timeoutIntervalForResource = 7 * 24 * 3600
        streamSession = URLSession(configuration: stream, delegate: trust, delegateQueue: nil)
    }

    convenience init(_ p: VersoProfile) {
        self.init(urls: p.urls, fingerprint: p.fingerprint, token: p.token)
        station = p.station
    }

    /// A session lives, with its connections, until it is told to end.
    deinit {
        session.finishTasksAndInvalidate()
        streamSession.finishTasksAndInvalidate()
    }

    /// The address that answered last: shown in the menu.
    var address: String? { lock.withLock { chosen } }

    private func choose(_ base: String, _ network: Int) { lock.withLock { chosen = base; chosenAt = network } }

    /// The addresses in the order to try: the one that answered last goes first until the network changes. `probe` —
    /// for a request that waits long: without a trusted address, `/health` of all at once tells who answers now.
    private func order(probe: Bool) async -> [String] {
        let network = NetworkChanges.count
        var first = lock.withLock { chosenAt == network ? chosen : nil }
        if first == nil && probe && urls.count > 1 {
            first = await withTaskGroup(of: String?.self) { group in
                for base in urls {
                    guard let url = URL(string: base.trimmingCharacters(in: CharacterSet(charactersIn: "/")) + "/health") else { continue }
                    group.addTask { [session] in
                        let answer = try? await session.data(for: URLRequest(url: url, timeoutInterval: 4))
                        return (answer?.1 as? HTTPURLResponse)?.statusCode == 200 ? base : nil
                    }
                }
                for await base in group where base != nil { group.cancelAll(); return base }
                return nil
            }
            if let first { choose(first, network) }
        }
        return first.map { f in [f] + urls.filter { $0 != f } } ?? urls
    }

    func station() async throws -> Station { try await get("/station") }
    func me() async throws -> VersoMe { try await get("/me") }
    func status() async throws -> VersoStatus { try await get("/status") }
    /// The answer comes at once; how it goes is in `status`.
    func updateStation() async throws -> VersoStatus { try await post("/station/update", [:]) }
    func stats() async throws -> Data { try await request("/stats", timeout: 8) }
    func load() async throws -> StationLoad { try await get("/load") }
    func chatRequests(limit: Int) async throws -> ChatRequests { try await get("/requests?limit=\(limit)") }
    func tools() async throws -> [VersoTool] {
        let data = try await request("/tools")
        let json = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        return (json?["tools"] as? [[String: Any]] ?? []).compactMap(VersoTool.init)
    }
    func llm() async throws -> VersoLlmCatalog { try await get("/llm") }

    func start(_ engine: String, preset: String?, confirm: Bool) async throws -> Station {
        var body: [String: Any] = ["confirm": confirm]
        if let preset { body["preset"] = preset }
        return try await post("/station/engines/\(engine)/start", body)
    }
    func stop(_ engine: String, confirm: Bool) async throws -> Station {
        try await post("/station/engines/\(engine)/stop", ["confirm": confirm])
    }
    func action(_ id: String, confirm: Bool) async throws -> Station {
        try await post("/station/actions/\(id)", ["confirm": confirm])
    }

    func createRun(tool: String, input: [String: Any]) async throws -> VersoRun {
        let body: [String: Any] = ["tool_id": tool, "input": input]
        return try decode(VersoRun.self, try await request("/runs", method: "POST", json: body,
                                                           headers: ["Idempotency-Key": UUID().uuidString]))
    }
    func upload(_ file: URL) async throws -> String {
        struct Upload: Decodable { let upload_id: String }
        // only ASCII stays as it is: URL of macOS 13 takes no other letters
        let plain = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_.")
        let name = file.lastPathComponent.addingPercentEncoding(withAllowedCharacters: plain) ?? "file"
        let data = try await request("/uploads?filename=" + name, method: "POST", timeout: 300, file: file)
        return try decode(Upload.self, data).upload_id
    }

    func cancelRun(_ id: String) async throws {
        _ = try await request("/runs/\(id)/cancel", method: "POST")
    }
    func run(_ id: String) async throws -> VersoRun { try await get("/runs/\(id)") }
    func unfinishedRuns() async throws -> [VersoRun] {
        struct Page: Decodable { let runs: [VersoRun] }
        return try await (get("/runs?status=queued,running,cancelling&limit=50") as Page).runs
    }
    /// The user agreed that a queued run's engine may stop what runs now (needs `station.control`).
    func allowEngineSwitch(_ id: String) async throws -> VersoRun {
        try decode(VersoRun.self, try await request("/runs/\(id)/allow-engine-switch", method: "POST"))
    }
    /// The latest pipelines this device may see. The unfinished ones come with their steps, which tell of a consent.
    func pipelines(limit: Int) async throws -> [VersoPipeline] {
        struct Page: Decodable { let pipelines: [VersoPipeline] }
        var page = try await (get("/pipelines?limit=\(limit)") as Page).pipelines
        for (index, pipeline) in page.enumerated() where !pipeline.isFinal {
            page[index] = try await get("/pipelines/\(pipeline.pipeline_id)")
        }
        return page
    }
    enum PipelineCommand: String { case cancel, resume, allowEngineSwitch = "allow-engine-switch" }
    func pipeline(_ id: String, _ command: PipelineCommand) async throws {
        // Resumed without the consent to switch engines: it is asked for if a step comes to need it.
        _ = try await request("/pipelines/\(id)/\(command.rawValue)", method: "POST")
    }
    /// A small file, in memory: a picture or a text to show.
    func artifact(_ id: String) async throws -> Data { try await request("/artifacts/\(id)/content", timeout: 300) }
    /// A file of any size, straight to the disk; `target` must not be there yet.
    func download(_ id: String, to target: URL) async throws {
        _ = try await request("/artifacts/\(id)/content", timeout: 300, into: target)
    }

    /// Exchange a pairing code for a token: no token yet, so the pinned key is all that guards the request.
    static func redeem(_ link: PairingLink) async throws -> String {
        struct Created: Decodable { let token: String }
        let c = VersoClient(urls: link.urls, fingerprint: link.fingerprint, token: "")
        let data = try await c.request("/pairings/redeem", method: "POST", json: ["code": link.code])
        return try c.decode(Created.self, data).token
    }

    /// The run until it is over, each state of it to `each`, which may throw to stop. The station tells of the changes
    /// over `/events`; one without them, or a broken connection, is asked every 2 s.
    func follow(_ first: VersoRun, _ each: (VersoRun) async throws -> Void) async throws -> VersoRun {
        struct Stopped: Error { let reason: Error }     // apart from the errors of the connection
        var run = first
        var streams = true
        while !run.isFinal {
            try await each(run)
            do {
                if streams, let last = try await hear(of: run.run_id, { run in
                    do { try await each(run) } catch { throw Stopped(reason: error) }
                }), last.isFinal { return last }
            } catch let stopped as Stopped {
                throw stopped.reason
            } catch let e as VersoError where e.code == "no_stream" {
                streams = false
            } catch is VersoError {}    // broken: the request below says whether the station still answers
            try await Task.sleep(nanoseconds: 2_000_000_000)
            run = try await self.run(run.run_id)
        }
        return run
    }

    /// `/events` about one run, up to its last state; nil if the connection ended before it.
    private func hear(of id: String, _ each: (VersoRun) async throws -> Void) async throws -> VersoRun? {
        struct Snapshot: Decodable { let runs: [VersoRun] }
        var last: VersoRun?
        try await stream("/events") { event, data in
            switch event {
            case "snapshot":
                // not among the unfinished ones: it ended before the connection was made
                guard let now = try? JSONDecoder().decode(Snapshot.self, from: data).runs.first(where: { $0.run_id == id }) else {
                    last = try await self.run(id)
                    return false
                }
                try await each(now)
            case "run":
                guard let now = try? JSONDecoder().decode(VersoRun.self, from: data), now.run_id == id else { return true }
                if now.isFinal {
                    last = now
                    return false
                }
                try await each(now)
            default: break
            }
            return true
        }
        return last
    }

    /// `/station/stream`: the station now and after every change, until the connection breaks (then it returns or
    /// throws, and the caller connects again). A server without the stream throws `VersoError` with code `no_stream`.
    func watchStation(_ each: @escaping @Sendable (Station) async -> Void) async throws {
        try await stream("/station/stream") { _, data in
            if let station = try? JSONDecoder().decode(Station.self, from: data) { await each(station) }
            return true
        }
    }

    func finishedRuns() async throws -> [VersoRun] {
        struct Page: Decodable { let runs: [VersoRun] }
        return try await (get("/runs?status=succeeded,failed,cancelled&limit=100") as Page).runs
    }

    enum RunEvent { case now([VersoRun]), changed(VersoRun) }

    /// `/events`: the unfinished runs this device may see, then every change of a run; ends as `watchStation` does.
    func watchRuns(_ each: @escaping (RunEvent) async -> Void) async throws {
        struct Snapshot: Decodable { let runs: [VersoRun] }
        try await stream("/events") { event, data in
            if event == "snapshot", let now = try? JSONDecoder().decode(Snapshot.self, from: data) { await each(.now(now.runs)) }
            if event == "run", let run = try? JSONDecoder().decode(VersoRun.self, from: data) { await each(.changed(run)) }
            return true
        }
    }

    /// Server-sent events of `path`, each with its name, until `each` answers false or the connection ends.
    private func stream(_ path: String, _ each: (String, Data) async throws -> Bool) async throws {
        let network = NetworkChanges.count
        let order = await order(probe: true)
        var lastError: Error = VersoError(kind: .unreachable, code: nil, text: L("verso.unreachable"))
        for base in order {
            guard let url = URL(string: base.trimmingCharacters(in: CharacterSet(charactersIn: "/")) + "/api/v1" + path)
            else { continue }
            var r = URLRequest(url: url)
            r.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
            r.setValue("text/event-stream", forHTTPHeaderField: "Accept")
            r.setValue(uiLanguage, forHTTPHeaderField: "Accept-Language")
            let refusals = trust?.refusalCount ?? 0
            do {
                let (bytes, response) = try await streamSession.bytes(for: r)
                let code = (response as? HTTPURLResponse)?.statusCode ?? 0
                if code == 404 { throw VersoError(kind: .server, code: "no_stream", text: L("verso.http", code)) }
                guard (200..<300).contains(code) else { throw Self.problem(Data(), code) }
                choose(base, network)
                var event = ""
                // not `bytes.lines`: it also breaks a line at U+2028 and U+0085, which JSON leaves inside a text
                var line = Data()
                for try await byte in bytes {
                    guard byte == 0x0A else { line.append(byte); continue }
                    if line.starts(with: Data("event:".utf8)) {
                        event = String(decoding: line.dropFirst(6), as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
                    } else if line.starts(with: Data("data:".utf8)), try await !each(event, Data(line.dropFirst(5))) {
                        return
                    }
                    line.removeAll(keepingCapacity: true)
                }
                return
            } catch let e as URLError {
                if e.code == .cancelled { throw CancellationError() }
                if let trust, trust.refusalCount > refusals {
                    throw VersoError(kind: .keyChanged, code: nil, text: L("verso.keyChanged", base))
                }
                lastError = e
            }
        }
        throw lastError
    }

    // MARK: plumbing

    private func get<T: Decodable>(_ path: String) async throws -> T { try decode(T.self, try await request(path)) }
    private func post<T: Decodable>(_ path: String, _ body: [String: Any]) async throws -> T {
        // station changes wait for the driver: a model loads for minutes
        try decode(T.self, try await request(path, method: "POST", json: body, timeout: 900))
    }

    private func decode<T: Decodable>(_ type: T.Type, _ data: Data) throws -> T {
        do { return try JSONDecoder().decode(type, from: data) }
        catch { throw VersoError(kind: .server, code: nil, text: L("verso.badAnswer")) }
    }

    /// One request; with several addresses the one that answered last goes first (`order`), the others after it if it
    /// does not answer at all. Any HTTP answer, or a refused key, ends the search. `into` — the answer goes to this file
    /// and not into memory.
    func request(_ path: String, method: String = "GET", json: [String: Any]? = nil, headers: [String: String] = [:],
                 timeout: TimeInterval = 10, file: URL? = nil, into target: URL? = nil) async throws -> Data {
        let network = NetworkChanges.count
        let order = await order(probe: method != "GET")
        var lastError: Error = VersoError(kind: .unreachable, code: nil, text: L("verso.unreachable"))
        for base in order {
            guard let url = URL(string: base.trimmingCharacters(in: CharacterSet(charactersIn: "/")) + "/api/v1" + path)
            else { continue }
            var r = URLRequest(url: url, timeoutInterval: order.count > 1 && method == "GET" ? min(timeout, 5) : timeout)
            r.httpMethod = method
            if !token.isEmpty { r.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
            // the station names its engines, presets, actions and groups in the language the deck shows
            r.setValue(uiLanguage, forHTTPHeaderField: "Accept-Language")
            if let json {
                r.httpBody = try? JSONSerialization.data(withJSONObject: json)
                r.setValue("application/json", forHTTPHeaderField: "Content-Type")
            }
            for (k, v) in headers { r.setValue(v, forHTTPHeaderField: k) }
            let refusals = trust?.refusalCount ?? 0
            do {
                let (data, response): (Data, URLResponse)
                if let file {
                    r.setValue("application/octet-stream", forHTTPHeaderField: "Content-Type")
                    (data, response) = try await session.upload(for: r, fromFile: file)
                } else if let target {
                    let temporary: URL
                    (temporary, response) = try await session.download(for: r)
                    defer { try? FileManager.default.removeItem(at: temporary) }
                    if (200..<300).contains((response as? HTTPURLResponse)?.statusCode ?? 0) {
                        try FileManager.default.moveItem(at: temporary, to: target)
                        data = Data()
                    } else {
                        data = (try? Data(contentsOf: temporary)) ?? Data()
                    }
                } else {
                    (data, response) = try await session.data(for: r)
                }
                choose(base, network)
                let code = (response as? HTTPURLResponse)?.statusCode ?? 0
                guard (200..<300).contains(code) else { throw Self.problem(data, code) }
                return data
            } catch let e as URLError {
                if let trust, trust.refusalCount > refusals {
                    throw VersoError(kind: .keyChanged, code: nil, text: L("verso.keyChanged", base))
                }
                if e.code == .cancelled { throw CancellationError() }
                lastError = VersoError(kind: .unreachable, code: nil,
                                       text: L("verso.unreachableAt", base, e.localizedDescription))
                // a timeout of a long change is not "unreachable": the station may still be doing it
                if method != "GET" && e.code == .timedOut { throw lastError }
            }
        }
        lock.withLock { chosen = nil }
        throw lastError
    }

    static func problem(_ data: Data, _ code: Int) -> VersoError {
        struct Problem: Decodable { let code: String; let detail: String }
        if code == 401 { return VersoError(kind: .unauthorized, code: nil, text: L("verso.unauthorized")) }
        if let p = try? JSONDecoder().decode(Problem.self, from: data) {
            return VersoError(kind: p.code == "confirmation_required" ? .confirmationRequired : .server, code: p.code, text: p.detail)
        }
        return VersoError(kind: .server, code: nil, text: L("verso.http", code))
    }
}
