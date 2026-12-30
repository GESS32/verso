// The station's chat (`/v1` of Verso) on 127.0.0.1 for agents on this Mac — pi, opencode and anything
// OpenAI-compatible: they talk plain HTTP to localhost, the app forwards to the station over HTTPS with the pinned key
// and the device token, and picks the address that answers (home or the tailnet). No SSH tunnel to drop when the Mac
// sleeps: every request finds its way again.
//
// A browser page must not reach the model, so a request needs the local key from `deck-chat.json` (next to the
// CLI's config.json, mode 600). Responses stream as they come (SSE); a client that hangs up cancels the request,
// and the station stops generating.
//
// /mcp goes to the station the same way: its tools for agents over MCP, such as web search.
import Foundation
import Network

final class ChatProxy: @unchecked Sendable {
    static let defaultPort: UInt16 = 8077
    /// Longest request body: a 1M-token context with pictures.
    static let maxBody = 256 << 20
    /// A request must arrive whole within this long: a client that stops halfway no longer holds a connection.
    nonisolated(unsafe) static var readLimit: TimeInterval = 120
    /// After the Mac wakes, a request begun before the sleep has this long to hear from the station; then its client
    /// gets 502 (or a hang-up, once the answer has begun) instead of waiting out timers that stood still in the sleep.
    nonisolated(unsafe) static var wakeGrace: TimeInterval = 60

    let port: UInt16
    let key: String
    var url: String { "http://127.0.0.1:\(port)/v1" }
    /// Where the agents' MCP configs point: with the tool groups the agents chose, so they are offered only those;
    /// `-name` beside the group ids names a tool the station leaves out of its groups.
    var mcpURL: String {
        let plain = "http://127.0.0.1:\(port)/mcp"
        let off = Self.agentToolsOff.filter(Self.groupID).map { "-\($0)" }
        guard let groups = Self.agentGroups else {
            return off.isEmpty ? plain : plain + "?groups=" + off.joined(separator: ",")
        }
        let ids = groups.filter(Self.groupID)
        guard !ids.isEmpty else { return plain + "?groups=none" }
        return plain + "?groups=" + (ids + off).joined(separator: ",")
    }
    /// The tool groups the agents chose (UserDefaults `agentToolGroups`). nil — the key is absent: the station offers
    /// all of its groups. An empty choice: none of them. Setting nil removes the key again.
    nonisolated(unsafe) static var agentGroups: [String]? {
        get { UserDefaults.standard.stringArray(forKey: "agentToolGroups") }
        set {
            if let groups = newValue { UserDefaults.standard.set(groups, forKey: "agentToolGroups") }
            else { UserDefaults.standard.removeObject(forKey: "agentToolGroups") }
        }
    }
    /// The single tools the agents chose to do without (UserDefaults `agentToolsOff`), their names; an empty list
    /// stores no key. A name passes the same check as a group id.
    nonisolated(unsafe) static var agentToolsOff: [String] {
        get { UserDefaults.standard.stringArray(forKey: "agentToolsOff") ?? [] }
        set {
            if newValue.isEmpty { UserDefaults.standard.removeObject(forKey: "agentToolsOff") }
            else { UserDefaults.standard.set(newValue, forKey: "agentToolsOff") }
        }
    }
    /// Adds or removes one group of the station's `groups`. The tools the user left out of it stay left out, for the
    /// day the group is switched on again. With every group chosen nil is stored, so groups the station grows later
    /// reach the agents as well.
    static func setAgentGroup(_ id: String, on: Bool, of groups: [VersoLlmCatalog.Group]) {
        let ids = groups.map { $0.id }
        var chosen = Set(agentGroups ?? ids)
        if on { chosen.insert(id) } else { chosen.remove(id) }
        let picked = ids.filter { chosen.contains($0) }
        agentGroups = picked.count == ids.count ? nil : picked
        // a group that went off with its last tool comes back whole: switched on, it must give something
        let names = groups.first { $0.id == id }?.tools.map { $0.name } ?? []
        if on, names.allSatisfy(agentToolsOff.contains) { agentToolsOff = agentToolsOff.filter { !names.contains($0) } }
    }
    /// Adds or removes one tool of a group. With its last tool left out the group has nothing to give and goes off.
    static func setAgentTool(_ name: String, on: Bool, in group: VersoLlmCatalog.Group, of groups: [VersoLlmCatalog.Group]) {
        agentToolsOff = agentToolsOff.filter { $0 != name } + (on ? [] : [name])
        if group.tools.allSatisfy({ agentToolsOff.contains($0.name) }) { setAgentGroup(group.id, on: false, of: groups) }
    }
    /// A group id as the station names it: lowercase ASCII letters, digits, `_` and `-`; anything else is no group id.
    private static let groupIDCharacters = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyz0123456789_-")
    static func groupID(_ id: String) -> Bool {
        !id.isEmpty && id.unicodeScalars.allSatisfy { groupIDCharacters.contains($0) }
    }
    /// Listening: the agents' configs may point here.
    var ready: Bool { lock.withLock { listening } }
    /// The last start() could not listen (the port is busy), reset by the next start().
    var failed: Bool { lock.withLock { listenFailed } }

    private let queue = DispatchQueue(label: "verso.chat-proxy")
    private let lock = NSLock()
    private var listening = false
    private var listenFailed = false
    private var listener: NWListener?
    private var profile: VersoProfile?
    private var session: URLSession?
    private var trust: VersoTrustDelegate?
    private var chosen: String?
    private var checkedAt = Date.distantPast
    /// `NetworkChanges.count` at that check
    private var checkedOn = 0
    private var onReady: (@Sendable () -> Void)?
    private var flights: [ObjectIdentifier: Flight] = [:]
    private var awake: NSObjectProtocol?
    private var sleptAt: Date?

    /// Requests being forwarded now; while there are any, the Mac does not go to sleep for idleness.
    var forwarding: Int { lock.withLock { flights.count } }

    /// The Mac goes to sleep (a closed lid; idle sleep is held off while requests are in flight).
    func slept() { lock.withLock { sleptAt = Date() } }

    /// The Mac woke up: a request begun before the sleep that hears nothing from the station within `wakeGrace` is
    /// given up. The answer of a short sleep may still come, hence the grace: the station's work is not thrown away.
    func woke() {
        let wokeAt = Date()
        let suspects = lock.withLock { () -> [Flight] in
            let since = sleptAt ?? wokeAt
            sleptAt = nil
            return flights.values.filter { $0.began <= since }
        }
        guard !suspects.isEmpty else { return }
        queue.asyncAfter(deadline: .now() + Self.wakeGrace) { [weak self] in
            guard let self else { return }
            let silent = self.lock.withLock {
                suspects.filter { self.flights[ObjectIdentifier($0)] != nil && $0.heard < wokeAt }
                    .map { flight -> Task<Void, Never>? in flight.lost = true; return flight.task }
            }
            if !silent.isEmpty { NSLog("Verso: chat proxy: \(silent.count) request(s) lost in the Mac's sleep") }
            for task in silent { task?.cancel() }
        }
    }

    /// Called on the main queue every time the listener becomes ready; pass nil to clear.
    func whenReady(_ f: (@Sendable () -> Void)?) { lock.withLock { onReady = f } }

    /// The key file: `deck-chat.json` next to the CLI's `config.json`. Created once, then the same key stays.
    static var keyFile: URL { VersoProfile.configURL.deletingLastPathComponent().appendingPathComponent("deck-chat.json") }

    init(port: UInt16 = ChatProxy.defaultPort) {
        self.port = port
        let file = Self.keyFile
        let saved = (try? Data(contentsOf: file)).flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
        if let k = saved?["key"] as? String, k.count >= 32, saved?["url"] as? String == "http://127.0.0.1:\(port)/v1" {
            key = k
        } else {
            key = (0..<24).map { _ in String(format: "%02x", UInt8.random(in: 0...255)) }.joined()
            try? FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true,
                                                     attributes: [.posixPermissions: 0o700])
            let body = ["url": "http://127.0.0.1:\(port)/v1", "key": key]
            if let data = try? JSONSerialization.data(withJSONObject: body, options: [.prettyPrinted, .sortedKeys]) {
                FileManager.default.createFile(atPath: file.path, contents: data, attributes: [.posixPermissions: 0o600])
            }
        }
    }

    /// The station to forward to; nil — not paired, requests get 503.
    func use(_ p: VersoProfile?) {
        lock.withLock {
            guard p != profile else { return }
            // the same station with one more address: the answers on their way go on
            let same = session != nil && p?.token == profile?.token && p?.fingerprint == profile?.fingerprint
            profile = p
            chosen = nil
            guard !same else { return }
            session?.invalidateAndCancel()
            trust = p?.fingerprint.map { VersoTrustDelegate(pinned: $0) }
            let config = URLSessionConfiguration.ephemeral
            // a long prompt is read for minutes before the first byte; the limit is for a station that went silent
            config.timeoutIntervalForRequest = 1800
            config.timeoutIntervalForResource = 24 * 3600
            session = p.map { _ in URLSession(configuration: config, delegate: trust, delegateQueue: nil) }
        }
    }

    func stop() {
        lock.withLock {
            listener?.cancel()
            listener = nil
            listening = false
        }
    }

    func start() {
        lock.withLock { listenFailed = false }
        let params = NWParameters.tcp
        params.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: NWEndpoint.Port(rawValue: port)!)
        params.acceptLocalOnly = true
        guard let l = try? NWListener(using: params) else {
            NSLog("Verso: chat proxy: cannot listen on 127.0.0.1:\(port)")
            lock.withLock { listenFailed = true }
            return
        }
        // installed before the listener starts: its first .ready must find it in place
        lock.withLock { listener?.cancel(); listener = l }
        l.stateUpdateHandler = { [weak self, weak l] state in
            guard let self else { return }
            // stopped or replaced since: a late .ready/.failed of this listener is none of our business
            let current = self.lock.withLock { self.listener === l }
            guard current else { return }
            switch state {
            case .ready:
                self.lock.withLock { self.listening = true }
                // tell whoever waits for the proxy (the agents' configs are written then)
                let ready = self.lock.withLock { self.onReady }
                if let ready { DispatchQueue.main.async { ready() } }
            case .failed(let e):
                NSLog("Verso: chat proxy on 127.0.0.1:\(self.port): \(e)")
                self.lock.withLock { self.listening = false; self.listenFailed = true }
            default: break
            }
        }
        l.newConnectionHandler = { [weak self] conn in self?.serve(conn) }
        l.start(queue: queue)
    }

    // MARK: one request per connection

    private func serve(_ conn: NWConnection) {
        conn.start(queue: queue)
        let arrived = Arrived()
        // the receive callbacks run on the same queue, so the flag needs no lock
        queue.asyncAfter(deadline: .now() + Self.readLimit) { if !arrived.done { conn.cancel() } }
        read(conn, Data(), arrived)
    }

    private func read(_ conn: NWConnection, _ buffer: Data, _ arrived: Arrived) {
        conn.receive(minimumIncompleteLength: 1, maximumLength: 1 << 20) { [weak self] data, _, done, error in
            guard let self else { conn.cancel(); return }
            var buf = buffer
            if let data { buf.append(data) }
            guard let end = buf.range(of: Data("\r\n\r\n".utf8)) else {
                if error != nil || done || buf.count > 65536 { conn.cancel() } else { self.read(conn, buf, arrived) }
                return
            }
            let head = String(decoding: buf[..<end.lowerBound], as: UTF8.self)
            let lines = head.components(separatedBy: "\r\n")
            var headers: [String: String] = [:]
            for line in lines.dropFirst() {
                guard let colon = line.firstIndex(of: ":") else { continue }
                headers[line[..<colon].lowercased()] = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
            }
            let first = lines[0].split(separator: " ")
            guard first.count >= 2 else { return self.fail(conn, 400, "bad request") }
            let (method, target) = (String(first[0]), String(first[1]))
            if headers["transfer-encoding"] != nil { return self.fail(conn, 411, "send the body with Content-Length") }
            let length = Int(headers["content-length"] ?? "0") ?? -1
            guard length >= 0, length <= Self.maxBody else { return self.fail(conn, 413, "the request is too large") }
            let body = buf[end.upperBound...]
            self.readBody(conn, Data(body), length) { body in
                arrived.done = true
                self.forward(conn, method: method, target: target, headers: headers, body: body)
            }
        }
    }

    private func readBody(_ conn: NWConnection, _ have: Data, _ length: Int, then: @escaping (Data) -> Void) {
        if have.count >= length { return then(have.prefix(length)) }
        conn.receive(minimumIncompleteLength: 1, maximumLength: 1 << 20) { [weak self] data, _, done, error in
            var buf = have
            if let data { buf.append(data) }
            if buf.count >= length { return then(buf.prefix(length)) }
            if error != nil || done { conn.cancel(); return }
            self?.readBody(conn, buf, length, then: then)
        }
    }

    /// `/mcp?groups=a,b,-tool`: the station offers only the named groups and leaves the named tools out (the `-` of
    /// an exclusion is in the set below, so both come through). Anything else after `/mcp` is not a path we pass on.
    static func mcpPath(_ target: String) -> Bool {
        guard let list = target.hasPrefix("/mcp?groups=") ? target.dropFirst("/mcp?groups=".count) : nil else { return false }
        return !list.isEmpty && list.utf8.allSatisfy { c in
            (c >= UInt8(ascii: "a") && c <= UInt8(ascii: "z")) || (c >= UInt8(ascii: "0") && c <= UInt8(ascii: "9")) ||
                c == UInt8(ascii: "_") || c == UInt8(ascii: "-") || c == UInt8(ascii: ",")
        }
    }

    private func forward(_ conn: NWConnection, method: String, target: String, headers: [String: String], body: Data) {
        guard headers["authorization"] == "Bearer \(key)" else {
            return fail(conn, 401, "the key is wrong: it is in \(Self.keyFile.path)")
        }
        guard target.hasPrefix("/v1/") || target == "/v1" || target == "/mcp" || Self.mcpPath(target) else {
            return fail(conn, 404, "only /v1 and /mcp are forwarded")
        }
        let (profile, session) = lock.withLock { (self.profile, self.session) }
        guard let profile, let session else {
            return fail(conn, 503, "Verso Deck is not connected to a station")
        }
        let flight = Flight()
        let task = Task {
            self.began(flight)
            defer { self.ended(flight) }
            guard let base = await self.address(profile, session) else {
                return self.fail(conn, 502, "the station does not answer at \(profile.urls.joined(separator: ", "))")
            }
            guard let url = URL(string: base.trimmingCharacters(in: CharacterSet(charactersIn: "/")) + target) else {
                return self.fail(conn, 400, "bad path")
            }
            var r = URLRequest(url: url)
            r.httpMethod = method
            r.setValue("Bearer \(profile.token)", forHTTPHeaderField: "Authorization")
            // `user-agent` tells the station's journal which program of this Mac asks: pi, opencode
            // `x-verso-tools` lets a local agent say which of the station's groups it wants the station to loop over
            for name in ["content-type", "accept", "user-agent", "mcp-protocol-version", "x-verso-tools", "anthropic-version", "anthropic-beta"] { if let v = headers[name] { r.setValue(v, forHTTPHeaderField: name) } }
            if !body.isEmpty { r.httpBody = body }
            var started = false
            do {
                let (bytes, response) = try await session.bytes(for: r)
                self.lock.withLock { self.checkedAt = Date(); flight.heard = Date() }
                let http = response as? HTTPURLResponse
                let code = http?.statusCode ?? 502
                var head = "HTTP/1.1 \(code) \(HTTPURLResponse.localizedString(forStatusCode: code))\r\n"
                head += "Content-Type: \(http?.value(forHTTPHeaderField: "Content-Type") ?? "application/json")\r\n"
                head += "Cache-Control: no-cache\r\nConnection: close\r\n\r\n"
                started = true
                try await self.send(conn, Data(head.utf8))
                // flush at every line end: SSE events arrive as they are made
                var chunk = Data()
                for try await byte in bytes {
                    chunk.append(byte)
                    if byte == 0x0A || chunk.count >= 65536 {
                        self.lock.withLock { flight.heard = Date() }
                        try await self.send(conn, chunk)
                        chunk.removeAll(keepingCapacity: true)
                    }
                }
                if !chunk.isEmpty { try await self.send(conn, chunk) }
                conn.send(content: nil, isComplete: true, completion: .contentProcessed { _ in conn.cancel() })
            } catch _ where self.lock.withLock({ flight.lost }) {
                if started { conn.cancel() } else {
                    self.fail(conn, 502, "the Mac slept during the request and the station's answer was lost: send it again")
                }
            } catch is CancellationError {
                conn.cancel()
            } catch {
                // the address is checked again before the next request
                self.lock.withLock { self.chosen = nil }
                if (error as? URLError)?.code != .cancelled {
                    NSLog("Verso: chat proxy: \(method) \(target): \(error.localizedDescription)")
                }
                // halfway through an answer there is no way to tell the client but to hang up
                if started { conn.cancel() } else { self.fail(conn, 502, "the station did not answer: \(error.localizedDescription)") }
            }
        }
        lock.withLock { flight.task = task }
        // the client hung up (an agent's Esc): cancel, and the station stops generating
        conn.stateUpdateHandler = { state in
            switch state {
            case .failed, .cancelled: task.cancel()
            default: break
            }
        }
        watchClose(conn, task)
    }

    private func watchClose(_ conn: NWConnection, _ task: Task<Void, Never>) {
        conn.receive(minimumIncompleteLength: 1, maximumLength: 4096) { [weak self] _, _, done, error in
            if done || error != nil { task.cancel() } else { self?.watchClose(conn, task) }
        }
    }

    /// The address that answered last, checked again after a minute of quiet, a failure or a change of the network:
    /// `/health` with a short limit, so an address out of reach does not hold a request for minutes.
    private func address(_ p: VersoProfile, _ session: URLSession) async -> String? {
        let network = NetworkChanges.count
        let (last, at, on) = lock.withLock { (chosen, checkedAt, checkedOn) }
        if let last, on == network, Date().timeIntervalSince(at) < 60 { return last }
        for base in ([last].compactMap { $0 } + p.urls.filter { $0 != last }) {
            guard let url = URL(string: base.trimmingCharacters(in: CharacterSet(charactersIn: "/")) + "/health") else { continue }
            if let (_, r) = try? await session.data(for: URLRequest(url: url, timeoutInterval: 4)),
               (r as? HTTPURLResponse)?.statusCode == 200 {
                lock.withLock { chosen = base; checkedAt = Date(); checkedOn = network }
                return base
            }
        }
        lock.withLock { chosen = nil }
        return nil
    }

    /// A request in flight keeps the Mac from sleeping for idleness: asleep, a request is lost and the clients' timers
    /// stop with it (2026-12-23 a request sent the second the Mac fell asleep was waited for an hour). A closed lid
    /// still puts the Mac to sleep.
    private func began(_ flight: Flight) {
        lock.withLock {
            flights[ObjectIdentifier(flight)] = flight
            if flights.count == 1 {
                awake = ProcessInfo.processInfo.beginActivity(options: .idleSystemSleepDisabled,
                                                              reason: "Verso Deck: a request to the station is in flight")
            }
        }
    }

    private func ended(_ flight: Flight) {
        lock.withLock {
            flights[ObjectIdentifier(flight)] = nil
            if flights.isEmpty, let a = awake {
                ProcessInfo.processInfo.endActivity(a)
                awake = nil
            }
        }
    }

    /// Cancelling the request cancels the connection, which completes a pending send with an error: a client that
    /// stopped reading cannot hold the request forever.
    private func send(_ conn: NWConnection, _ data: Data) async throws {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (c: CheckedContinuation<Void, Error>) in
                conn.send(content: data, completion: .contentProcessed { error in
                    if let error { c.resume(throwing: error) } else { c.resume() }
                })
            }
        } onCancel: {
            conn.cancel()
        }
    }

    /// An error in the OpenAI shape, which agents show as is.
    private func fail(_ conn: NWConnection, _ code: Int, _ message: String) {
        let body = (try? JSONSerialization.data(withJSONObject: ["error": ["message": "Verso Deck: \(message)",
                                                                            "type": "verso_deck", "code": code]])) ?? Data()
        var head = "HTTP/1.1 \(code) \(HTTPURLResponse.localizedString(forStatusCode: code))\r\n"
        head += "Content-Type: application/json\r\nContent-Length: \(body.count)\r\nConnection: close\r\n\r\n"
        conn.send(content: Data(head.utf8) + body, completion: .contentProcessed { _ in conn.cancel() })
    }
}

/// Whether a connection's request has arrived whole; touched only on the proxy's queue.
private final class Arrived: @unchecked Sendable {
    var done = false
}

/// One request being forwarded; its fields change under the proxy's lock.
private final class Flight: @unchecked Sendable {
    let began = Date()
    /// The last time the station was heard: the start, the answer's head, each piece of it.
    var heard = Date()
    /// Given up after the Mac's sleep: the client gets 502.
    var lost = false
    var task: Task<Void, Never>?
}
