// Checks of the app's Verso client (Verso.swift) against verso-mock: apps/deck/macos/dev/verso-check.sh runs it.
import Foundation
import Network

let home = FileManager.default.homeDirectoryForCurrentUser.path
let mock = ProcessInfo.processInfo.environment["VERSO_MOCK"] ?? "http://127.0.0.1:8792"
var failures = 0

func check(_ ok: Bool, _ what: String) {
    print((ok ? "ok    " : "FAIL  ") + what)
    if !ok { failures += 1 }
}

func control(_ path: String, _ body: [String: Any]?, method: String = "POST", token: String? = nil) async throws -> Data {
    var r = URLRequest(url: URL(string: mock + path)!)
    r.httpMethod = method
    if let token { r.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
    if let body {
        r.httpBody = try JSONSerialization.data(withJSONObject: body)
        r.setValue("application/json", forHTTPHeaderField: "Content-Type")
    }
    return try await URLSession.shared.data(for: r).0
}

@main
enum Check {
    static func main() async throws {
        setvbuf(stdout, nil, _IONBF, 0)
        _ = try await control("/_mock/faults", nil, method: "DELETE")
        _ = try await control("/_mock/reset", ["scenario": "default"])

        // pairing: a link from the admin's pairing, redeemed and saved as a CLI profile
        let pairing = try JSONSerialization.jsonObject(
            with: try await control("/api/v1/admin/pairings", ["name": "mac-check", "role": "admin"], token: "mock-admin-token")
        ) as? [String: Any]
        let code = pairing?["code"] as? String ?? ""
        check(PairingLink("verso://pair?url=https://h:8443&code=X") == nil, "an HTTPS link without a key is refused")
        check(PairingLink("verso://pair?url=https://h:8443&fingerprint=zz&code=X") == nil, "a broken key is refused")
        guard let link = PairingLink("verso://pair?url=\(mock)&url=http://127.0.0.1:9&code=\(code)") else {
            check(false, "the pairing link parses"); exit(1)
        }
        let token = try await VersoClient.redeem(link)
        check(!token.isEmpty, "the pairing code gives a token")
        try VersoProfile.save(name: "mock", link: link, token: token)
        try VersoProfile.save(name: "mock", link: link, token: token)   // again: replaces, the old token file goes
        let tokens = try FileManager.default.contentsOfDirectory(
            atPath: VersoProfile.configURL.deletingLastPathComponent().appendingPathComponent("tokens").path)
        check(tokens.count == 1, "pairing again replaces the profile's token file")
        let profile = VersoProfile.load()
        check(profile?.urls == [mock, "http://127.0.0.1:9"] && profile?.token == token, "the saved profile loads back")
        check(VersoProfile.name(of: mock) == "mock", "the profile is found by its address")
        let mine = try await VersoClient(profile!).me()
        check(mine.device?.device_id.isEmpty == false, "/me names the paired device")
        let told = mine.addresses ?? []
        check(told.contains("http://localhost:8792"), "/me tells the station's addresses")
        // the mock tells its addresses inside the container: on another PORT both are new
        let new = told.filter { $0 != mock }
        check(VersoProfile.learn(told, for: "mock") == new, "the profile learns only a new address")
        check(VersoProfile.load()?.urls == [mock, "http://127.0.0.1:9"] + new, "the learned address is saved")
        check(VersoProfile.learn(told, for: "mock").isEmpty, "a known address is not learned again")
        check(VersoProfile.learn(["https://pc.example:8443"], for: "mock").isEmpty, "no https address without a pinned key")

        // settings that cannot be read are not taken for empty ones: the profiles in them would be lost
        let kept = try Data(contentsOf: VersoProfile.configURL)
        let broken = Data("{\"profiles\": {\"home\": ".utf8)
        try broken.write(to: VersoProfile.configURL)
        do {
            try VersoProfile.save(name: "other", link: link, token: "t")
            check(false, "broken settings are not written over")
        } catch { check(try Data(contentsOf: VersoProfile.configURL) == broken, "broken settings are not written over") }
        try kept.write(to: VersoProfile.configURL)

        // the second address does not answer: the first one serves, and is kept
        let c = VersoClient(urls: ["http://127.0.0.1:9", mock], fingerprint: nil, token: "mock-admin-token")
        var station = try await c.station()
        for e in station.engines where e.on { station = try await c.stop(e.engine_id, confirm: true) }
        check(c.address == mock, "an address that does not answer is skipped")
        try await networkChecks()
        check(station.controllable && station.engine(kind: "chat") != nil && station.engine(kind: "images") != nil,
              "the station lists the chat and image engines")
        let me = try await c.me()
        check(me.permissions.contains("station.control"), "the admin may control the station")
        let status = try await c.status()
        check(!status.server_version.isEmpty && status.update_available?.version == ProcessInfo.processInfo.environment["NEW_VERSION"],
              "the station tells of its newer release, or of none")
        check(status.update_available.map { $0.package_manager == "apt" } ?? true, "and that apt installs it")
        if status.update_available?.one_step == true {
            var now = try await c.updateStation()
            check(now.update?.running == true, "an update of the station starts")
            for _ in 0..<40 where now.update?.running == true {
                try await Task.sleep(nanoseconds: 250_000_000)
                now = try await c.status()
            }
            check(now.update?.running == false && now.update?.error == nil && now.update_available == nil, "and ends")
        }
        let stats = try await c.stats()
        check((try? JSONSerialization.jsonObject(with: stats) as? [String: Any])?["vram"] is NSNumber, "the load has VRAM")

        // starting a second engine needs consent: the station says so, with consent it goes
        let chat = station.engine(kind: "chat")!, images = station.engine(kind: "images")!
        var s = try await c.start(chat.engine_id, preset: chat.presets.last?.preset_id, confirm: false)
        check(s.engine(kind: "chat")?.on == true, "the chat engine starts")
        check(s.engine(kind: "chat")?.speed?.tokens_per_second ?? 0 > 0, "a running chat engine tells its speed")
        check(chat.presets.contains { $0.requires_mode == "mode.server" }, "a preset tells the mode it needs")
        do {
            _ = try await c.start(images.engine_id, preset: nil, confirm: false)
            check(false, "a second engine asks for consent")
        } catch let e as VersoError {
            check(e.kind == .confirmationRequired && !e.text.isEmpty, "a second engine asks for consent: \(e.text)")
        }
        s = try await c.start(images.engine_id, preset: nil, confirm: true)
        check(s.engine(kind: "images")?.on == true && s.engine(kind: "chat")?.on == false, "with consent it takes the GPU")
        s = try await c.action("mode.server", confirm: true)
        check(s.action("mode.server")?.active == true, "the mode action switches the mode")
        s = try await c.stop(images.engine_id, confirm: true)
        check(s.engines.allSatisfy { !$0.on }, "the engine stops")
        s = try await c.action("mode.desktop", confirm: true)
        check(s.gpu_others?.isEmpty == false, "the station tells who else holds the GPU")
        s = try await c.action("mode.server", confirm: true)

        // a client token sees the station, but may not control it
        let client = VersoClient(urls: [mock], fingerprint: nil, token: "mock-token")
        let cm = try await client.me()
        check(!cm.permissions.contains("station.control"), "a client token has no station.control")
        do {
            _ = try await client.action("free", confirm: true)
            check(false, "a client token is refused")
        } catch let e as VersoError {
            check(e.kind == .server && e.code != nil, "a client token is refused: \(e.code ?? "")")
        }
        do {
            _ = try await VersoClient(urls: [mock], fingerprint: nil, token: "wrong").station()
            check(false, "a wrong token is refused")
        } catch let e as VersoError {
            check(e.kind == .unauthorized, "a wrong token is refused")
        }
        do {
            _ = try await VersoClient(urls: ["http://127.0.0.1:9"], fingerprint: nil, token: "x").station()
            check(false, "no answer is an error")
        } catch let e as VersoError {
            check(e.kind == .unreachable, "no answer is unreachable")
        }

        // a run: created, finished, its file downloaded
        let sample = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + " test.txt")
        try Data("test".utf8).write(to: sample)
        defer { try? FileManager.default.removeItem(at: sample) }
        let uploadID = try await c.upload(sample)
        check(!uploadID.isEmpty, "a file can be uploaded for a tool field")
        let tools = try await c.tools()
        check(tools.contains { $0.tool_id == "example/text-stats" }, "the tools are listed")
        // the LLM catalog: the groups an agent may be offered, and the prompt that goes with them
        let catalog = try await c.llm()
        let llmStation = catalog.groups.first { $0.id == "station" }
        check(llmStation?.isDefault == true && (llmStation?.tools ?? []).contains { $0.name == "station_status" },
              "the LLM catalog offers the station's tools by default")
        let llmWeb = catalog.groups.first { $0.id == "web" }
        check(llmWeb?.isDefault == false && (llmWeb?.tools ?? []).contains { $0.name == "web_search" },
              "the web group is offered but not by default")
        check(!catalog.instructions.isEmpty, "the LLM catalog tells how its tools are to be used")
        func finish(_ tool: String, _ input: [String: Any]) async throws -> VersoRun {
            var run = try await c.createRun(tool: tool, input: input)
            for _ in 0..<60 where !run.isFinal {
                try await Task.sleep(nanoseconds: 500_000_000)
                run = try await c.run(run.run_id)
            }
            return run
        }
        let cancelled = Task { try await c.request("/runs?limit=1") }
        cancelled.cancel()
        do {
            _ = try await cancelled.value
            check(false, "a cancelled request says so")
        } catch { check(error is CancellationError, "a cancelled request says so, not that the station is away: \(error)") }
        let failed = try await finish("mock/fail", [:])
        check(failed.status == "failed" && failed.error?.message.isEmpty == false, "a failed run carries its reason")
        do {
            _ = try await c.createRun(tool: "mock/nope", input: [:])
            check(false, "an unknown tool is refused")
        } catch let e as VersoError {
            check(e.code != nil, "an unknown tool is refused: \(e.code ?? "")")
        }
        var up = URLRequest(url: URL(string: mock + "/api/v1/uploads?filename=words.txt")!)
        up.httpMethod = "POST"
        up.setValue("Bearer mock-admin-token", forHTTPHeaderField: "Authorization")
        up.httpBody = Data("one two two three".utf8)
        let upload = try JSONSerialization.jsonObject(with: try await URLSession.shared.data(for: up).0) as? [String: Any]
        let run = try await finish("example/text-stats", ["text": ["upload_id": upload?["upload_id"] as? String ?? ""]])
        check(run.status == "succeeded", "a run succeeds: \(run.status) \(run.error?.message ?? "")")
        if let a = run.artifacts?.first {
            let data = try await c.artifact(a.artifact_id)
            check(Int64(data.count) == a.size, "its file downloads")
            let file = FileManager.default.temporaryDirectory.appendingPathComponent("verso-check-" + UUID().uuidString)
            defer { try? FileManager.default.removeItem(at: file) }
            try await c.download(a.artifact_id, to: file)
            check((try? Data(contentsOf: file)) == data, "its file goes straight to the disk")
            do {
                try await c.download("art_nope", to: file)
                check(false, "an unknown file is refused")
            } catch let e as VersoError {
                check(e.code == "not_found" && (try? Data(contentsOf: file)) == data, "a refusal is told, not saved: \(e.code ?? "")")
            }
        }

        try await stationStreamChecks(c)
        try await runEventChecks(c)
        try await chatProxyChecks()

        _ = try await control("/_mock/reset", ["scenario": "default"])
        print(failures == 0 ? "verso-check: ok" : "verso-check: \(failures) failed")
        exit(failures == 0 ? 0 : 1)
    }
}

/// Whether pmset lists this process's assertion against idle sleep (the running Deck may hold its own).
func sleepBlocked() -> Bool {
    let p = Process()
    p.executableURL = URL(fileURLWithPath: "/usr/bin/pmset")
    p.arguments = ["-g", "assertions"]
    let out = Pipe()
    p.standardOutput = out
    guard (try? p.run()) != nil else { return false }
    let text = String(decoding: out.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
    p.waitUntilExit()
    let me = "pid \(ProcessInfo.processInfo.processIdentifier)("
    return text.split(separator: "\n").contains { $0.contains(me) && $0.contains("Verso Deck: a request to the station is in flight") }
}

/// Sends the head of a request and part of its body, then waits; true when the proxy closes the connection.
func halfRequest(port: UInt16) -> Bool {
    let fd = socket(AF_INET, SOCK_STREAM, 0)
    defer { close(fd) }
    var addr = sockaddr_in()
    addr.sin_family = sa_family_t(AF_INET)
    addr.sin_port = port.bigEndian
    addr.sin_addr.s_addr = inet_addr("127.0.0.1")
    let connected = withUnsafePointer(to: &addr) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
    }
    guard connected == 0 else { return false }
    let head = "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 100\r\n\r\n{\"partial\":"
    _ = head.withCString { send(fd, $0, strlen($0), 0) }
    var wait = timeval(tv_sec: 5, tv_usec: 0)
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &wait, socklen_t(MemoryLayout<timeval>.size))
    var buf = [UInt8](repeating: 0, count: 64)
    return recv(fd, &buf, buf.count, 0) == 0
}

/// A local address that takes connections: `answers` — with 200 and an empty object, otherwise never, like an address
/// out of reach.
func localAddress(port: NWEndpoint.Port = .any, answers: Bool) async throws -> (NWListener, String) {
    let parameters = NWParameters.tcp
    parameters.allowLocalEndpointReuse = true
    parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: port)
    let listener = try NWListener(using: parameters)
    listener.newConnectionHandler = { conn in
        conn.start(queue: .global())
        conn.receive(minimumIncompleteLength: 1, maximumLength: 65536) { _, _, _, _ in
            let answer = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
            if answers { conn.send(content: Data(answer.utf8), completion: .contentProcessed { _ in conn.cancel() }) }
        }
    }
    listener.start(queue: .global())
    for _ in 0..<100 where (listener.port?.rawValue ?? 0) == 0 { try await Task.sleep(nanoseconds: 20_000_000) }
    return (listener, "http://127.0.0.1:\(listener.port?.rawValue ?? 0)")
}

/// The Mac's network changed (Wi-Fi, VPN): the station's address is chosen anew.
func networkChecks() async throws {
    _ = NetworkChanges.count
    try await Task.sleep(nanoseconds: 300_000_000)   // the monitor reports once when it starts

    // a command waits for minutes, so it must not start with an address that hangs
    let (hanging, silent) = try await localAddress(answers: false)
    let c = VersoClient(urls: [silent, mock], fingerprint: nil, token: "mock-admin-token")
    let started = Date()
    _ = try? await c.request("/no-such-route", method: "POST", json: [:], timeout: 12)
    check(c.address == mock && Date().timeIntervalSince(started) < 4, "a command goes straight to the address that answers")
    hanging.cancel()

    // the home address was out of reach; back home, it is tried first again
    let (probe, home) = try await localAddress(answers: true)
    let port = probe.port!
    probe.cancel()
    try await Task.sleep(nanoseconds: 200_000_000)
    let d = VersoClient(urls: [home, mock], fingerprint: nil, token: "mock-admin-token")
    _ = try await d.me()
    let (back, _) = try await localAddress(port: port, answers: true)
    _ = try await d.request("/me")
    let before = d.address
    NetworkChanges.happened()
    _ = try await d.request("/me")
    check(before == mock && d.address == home, "the address is chosen anew only after the network changes")
    back.cancel()
}

/// The chat proxy for pi and OpenCode (ChatProxy.swift) in front of the mock's /v1, and agent-config.py through it.
func chatProxyChecks() async throws {
    let proxy = ChatProxy(port: 8793)
    // the first address does not answer: the proxy finds the second
    proxy.use(VersoProfile(name: "m", urls: ["http://127.0.0.1:9", mock], fingerprint: nil, token: "mock-admin-token"))
    proxy.start()
    for _ in 0..<50 where !proxy.ready { try await Task.sleep(nanoseconds: 100_000_000) }
    check(proxy.ready && proxy.url == "http://127.0.0.1:8793/v1", "the chat proxy listens on 127.0.0.1")
    let saved = (try? Data(contentsOf: ChatProxy.keyFile)).flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
    let mode = (try? FileManager.default.attributesOfItem(atPath: ChatProxy.keyFile.path))?[.posixPermissions] as? Int
    check(saved?["key"] as? String == proxy.key && mode == 0o600, "its key is saved for the agents, readable only by the user")
    check(ChatProxy(port: 8793).key == proxy.key, "the key stays the same after a restart")

    func local(_ path: String, key: String?, body: [String: Any]? = nil) -> URLRequest {
        var r = URLRequest(url: URL(string: "http://127.0.0.1:8793" + path)!, timeoutInterval: 20)
        if let key { r.setValue("Bearer \(key)", forHTTPHeaderField: "Authorization") }
        if let body {
            r.httpMethod = "POST"
            r.httpBody = try? JSONSerialization.data(withJSONObject: body)
            r.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        return r
    }
    let status = { (r: URLResponse) in (r as? HTTPURLResponse)?.statusCode ?? 0 }
    var (data, response) = try await URLSession.shared.data(for: local("/v1/models", key: nil))
    check(status(response) == 401, "without the key the proxy refuses: a web page cannot reach the model")
    (data, response) = try await URLSession.shared.data(for: local("/api/v1/station", key: proxy.key))
    check(status(response) == 404, "only /v1 is forwarded, not the station's API")
    (data, response) = try await URLSession.shared.data(for: local("/v1/models", key: proxy.key))
    let models = (try? JSONSerialization.jsonObject(with: data) as? [String: Any])?["data"] as? [[String: Any]]
    check(status(response) == 200 && models?.first?["id"] != nil, "the station's models come through the proxy")

    // `X-Verso-Tools` tells the station which of its groups to loop over for the answer
    let withTools: [String: Any] = ["model": "mock-text", "stream": false,
                                    "messages": [["role": "user", "content": "what is on the station?"]]]
    var toolAsk = local("/v1/chat/completions", key: proxy.key, body: withTools)
    toolAsk.setValue("default", forHTTPHeaderField: "X-Verso-Tools")
    toolAsk.setValue("pi/1.11.0 (darwin; arm64)", forHTTPHeaderField: "User-Agent")
    let (toolData, toolSay) = try await URLSession.shared.data(for: toolAsk)
    let toolEvents = ((try? JSONSerialization.jsonObject(with: toolData) as? [String: Any])?["verso"] as? [String: Any])?["events"] as? [[String: Any]]
    check(status(toolSay) == 200 && (toolEvents ?? []).contains {
        ($0["verso"] as? [String: Any])?["event"] as? String == "tool_call"
            && ($0["verso"] as? [String: Any])?["name"] as? String == "station_status"
    }, "X-Verso-Tools reaches the station, which runs the tool's loop itself")
    // the row is written behind the answer
    let station = VersoClient(urls: [mock], fingerprint: nil, token: "mock-admin-token")
    var programs: [String?] = []
    for _ in 0..<20 where programs.first != "pi" {
        programs = (try? await station.chatRequests(limit: 1).requests.map(\.client)) ?? []
        try await Task.sleep(for: .milliseconds(100))
    }
    check(programs.first == "pi", "the station's journal names the program behind the proxy: \(programs)")

    let ask: [String: Any] = ["model": models?.first?["id"] as? String ?? "", "stream": true,
                              "messages": [["role": "user", "content": "hi"]]]
    let started = Date()
    let (bytes, streamed) = try await URLSession.shared.bytes(for: local("/v1/chat/completions", key: proxy.key, body: ask))
    var firstAt: TimeInterval?
    var events = 0
    var done = false
    var awakeWhileStreaming = false
    for try await line in bytes.lines where line.hasPrefix("data:") {
        if firstAt == nil {
            awakeWhileStreaming = proxy.forwarding == 1 && sleepBlocked()
        }
        firstAt = firstAt ?? Date().timeIntervalSince(started)
        events += 1
        if line.contains("[DONE]") { done = true }
    }
    let total = Date().timeIntervalSince(started)
    check(status(streamed) == 200 && events > 5 && done, "a streamed answer comes whole: \(events) events")
    check((firstAt ?? total) < total / 2, "it streams: the first words come before the end (\(firstAt ?? 0) of \(total) s)")
    check(awakeWhileStreaming, "while a request is in flight the Mac does not sleep for idleness (pmset sees the assertion)")
    for _ in 0..<40 where proxy.forwarding > 0 || sleepBlocked() { try await Task.sleep(nanoseconds: 50_000_000) }
    check(proxy.forwarding == 0 && !sleepBlocked(), "with no request in flight the Mac may sleep again")

    // the station told of one more address: the answer on its way goes on
    let going = Task {
        let (b, _) = try await URLSession.shared.bytes(for: local("/v1/chat/completions", key: proxy.key, body: ask))
        var whole = false
        for try await line in b.lines where line.contains("[DONE]") { whole = true }
        return whole
    }
    try await Task.sleep(nanoseconds: 600_000_000)
    proxy.use(VersoProfile(name: "m", urls: [mock, "http://127.0.0.1:9"], fingerprint: nil, token: "mock-admin-token"))
    check((try? await going.value) == true, "a new address of the station does not cut an answer off")

    // cancelled halfway: the proxy hangs up on the station, and the next request still works
    let half = Task {
        let (b, _) = try await URLSession.shared.bytes(for: local("/v1/chat/completions", key: proxy.key, body: ask))
        for try await _ in b.lines {}
    }
    try await Task.sleep(nanoseconds: 300_000_000)
    half.cancel()
    (data, response) = try await URLSession.shared.data(for: local("/v1/models", key: proxy.key))
    check(status(response) == 200, "after a client hangs up the proxy goes on")

    // a client that stops halfway through its request is dropped
    ChatProxy.readLimit = 1
    let cut = Date()
    let dropped = halfRequest(port: 8793)
    ChatProxy.readLimit = 120
    check(dropped && Date().timeIntervalSince(cut) < 4, "a request that never arrives whole is dropped after the limit")

    // the Mac's sleep: a request begun before it that stays silent after the wake gets 502 once the grace is over,
    // an answer that keeps coming is left alone
    ChatProxy.wakeGrace = 1
    var plain = ask
    plain["stream"] = false
    _ = try await control("/_mock/faults", ["route": "POST /v1/chat/completions", "delay": 6])
    let slept = Date()
    let silent = Task { try await URLSession.shared.data(for: local("/v1/chat/completions", key: proxy.key, body: plain)) }
    try await Task.sleep(nanoseconds: 300_000_000)
    proxy.slept()
    proxy.woke()
    let (lostBody, lost) = try await silent.value
    check(status(lost) == 502 && Date().timeIntervalSince(slept) < 4 && String(decoding: lostBody, as: UTF8.self).contains("slept"),
          "a request silent after the Mac's sleep gets 502 after the grace (\(status(lost)) in \(Date().timeIntervalSince(slept)) s)")
    _ = try await control("/_mock/faults", nil, method: "DELETE")
    let streaming = Task { () -> Bool in
        let (b, _) = try await URLSession.shared.bytes(for: local("/v1/chat/completions", key: proxy.key, body: ask))
        var whole = false
        for try await line in b.lines where line.contains("[DONE]") { whole = true }
        return whole
    }
    try await Task.sleep(nanoseconds: 200_000_000)
    proxy.slept()
    proxy.woke()
    let whole = try await streaming.value
    check(whole, "an answer that keeps coming after the wake is left alone")
    ChatProxy.wakeGrace = 60

    // /mcp: the station's tools for agents through the proxy; on the mock verso/web-search and verso/web-read
    func rpc(_ method: String, _ params: [String: Any] = [:], id: Int? = 1, key: String? = proxy.key) async throws
        -> (Int, [String: Any]?) {
        var m: [String: Any] = ["jsonrpc": "2.0", "method": method, "params": params]
        if let id { m["id"] = id }
        let (d, r) = try await URLSession.shared.data(for: local("/mcp", key: key, body: m))
        return (status(r), try? JSONSerialization.jsonObject(with: d) as? [String: Any])
    }
    /// The JSON the tool answered with, nil for an error.
    func result(_ answer: [String: Any]?) -> [String: Any]? {
        let r = answer?["result"] as? [String: Any]
        guard r?["isError"] as? Bool == false, let text = (r?["content"] as? [[String: Any]])?.first?["text"] as? String
        else { return nil }
        return try? JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any]
    }
    var (code, answer) = try await rpc("initialize", ["protocolVersion": "2025-03-26", "capabilities": [:],
                                                      "clientInfo": ["name": "check", "version": "1"]])
    let info = answer?["result"] as? [String: Any]
    check(code == 200 && info?["protocolVersion"] as? String == "2025-03-26"
          && (info?["serverInfo"] as? [String: Any])?["name"] as? String == "verso", "MCP: initialize reaches the station")
    (code, _) = try await rpc("notifications/initialized", id: nil)
    check(code == 202, "MCP: a notification is accepted with 202")
    (code, _) = try await rpc("tools/list", key: nil)
    check(code == 401, "MCP: without the key the proxy refuses")
    (code, answer) = try await rpc("tools/list")
    let names = ((answer?["result"] as? [String: Any])?["tools"] as? [[String: Any]])?.compactMap { $0["name"] as? String }
    // the station's own tools (apps/station/crates/verso-station/src/llm.rs) and those of the mock's packages
    check(names?.sorted() == ["draft_pipeline", "draw_picture", "extract_audio", "list_tools", "my_runs", "read_file",
                              "run_status", "station_load", "station_status", "web_read", "web_search"],
          "MCP: the station's agent tools are listed: \(names ?? [])")
    (code, answer) = try await rpc("tools/call", ["name": "web_search", "arguments": ["q": "rust async"]])
    let results = result(answer)?["results"] as? [[String: Any]]
    check(results?.count == 5 && results?.first?["url"] as? String == "https://example.com/rust-async/1",
          "MCP: web_search gives five results")
    (code, answer) = try await rpc("tools/call", ["name": "web_read", "arguments": [
        "urls": "https://example.com/a https://blocked.example/b", "query": "tea"]])
    let pages = result(answer)?["pages"] as? [[String: Any]]
    check(pages?.compactMap { $0["status"] as? String } == ["ok", "access_denied"],
          "MCP: web_read gives the text and why a page was not read")

    // `?groups=` names the groups the agents chose; nothing else after /mcp is a path the proxy passes on
    let groupAsk: [String: Any] = ["jsonrpc": "2.0", "method": "tools/list", "id": 1]
    (data, response) = try await URLSession.shared.data(for: local("/mcp?groups=station", key: proxy.key, body: groupAsk))
    let kept = ((try? JSONSerialization.jsonObject(with: data) as? [String: Any])?["result"] as? [String: Any])?["tools"] as? [[String: Any]]
    let keptNames = kept?.compactMap { $0["name"] as? String }
    check(status(response) == 200 && keptNames?.contains("station_status") == true
          && !(keptNames ?? []).contains("web_search"),
          "MCP: ?groups=station lists the station's tools and not the web's: \(keptNames ?? [])")
    for path in ["/mcp?groups=Bad!", "/mcp?x=1"] {
        (data, response) = try await URLSession.shared.data(for: local(path, key: proxy.key, body: groupAsk))
        check(status(response) == 404 && String(decoding: data, as: UTF8.self).contains("Verso Deck"),
              "MCP: \(path) is a 404 of the proxy itself, not of the station")
    }

    // where the agents' MCP configs point: the tool groups they chose, kept in UserDefaults
    let groupsSaved = ChatProxy.agentGroups
    let offSaved = ChatProxy.agentToolsOff
    ChatProxy.agentToolsOff = []
    ChatProxy.agentGroups = nil
    check(proxy.mcpURL.hasSuffix("/mcp"), "with no choice of groups the agents get every group")
    ChatProxy.agentGroups = ["web", "station"]
    check(proxy.mcpURL.hasSuffix("/mcp?groups=web,station"), "the chosen groups go into the URL")
    ChatProxy.agentGroups = []
    check(proxy.mcpURL.hasSuffix("/mcp?groups=none"), "an empty choice names no group at all")
    ChatProxy.agentGroups = ["Bad!", "web"]
    check(proxy.mcpURL.hasSuffix("/mcp?groups=web"), "what is no group id is left out of the URL")
    // the tools the agents chose to do without go into the URL as `-name`, alone or beside the group ids
    ChatProxy.agentGroups = nil
    ChatProxy.agentToolsOff = ["web_search", "web_read"]
    check(proxy.mcpURL.hasSuffix("/mcp?groups=-web_search,-web_read"), "the tools left out go into the URL as -name")
    ChatProxy.agentToolsOff = ["Bad! name", "web_search"]
    check(proxy.mcpURL.hasSuffix("/mcp?groups=-web_search"), "what is no tool name is left out of the URL")
    ChatProxy.agentGroups = ["web", "station"]
    ChatProxy.agentToolsOff = ["web_read"]
    check(proxy.mcpURL.hasSuffix("/mcp?groups=web,station,-web_read"), "the groups and the tools off share one URL")
    ChatProxy.agentGroups = []
    check(proxy.mcpURL.hasSuffix("/mcp?groups=none"), "an empty choice of groups names no tool off either")
    // the choice made in Settings: a group switched off and on again keeps the tools the user left out of it
    func group(_ id: String, _ tools: String...) -> VersoLlmCatalog.Group {
        .init(id: id, isDefault: true, tools: tools.map { .init(name: $0, title: $0, description: "") })
    }
    let choice = [group("web", "web_search", "web_read"), group("station", "my_runs")]
    ChatProxy.agentGroups = nil
    ChatProxy.agentToolsOff = []
    ChatProxy.setAgentTool("web_read", on: false, in: choice[0], of: choice)
    ChatProxy.setAgentGroup("web", on: false, of: choice)
    check(proxy.mcpURL.hasSuffix("/mcp?groups=station,-web_read"), "a group switched off leaves the URL")
    ChatProxy.setAgentGroup("web", on: true, of: choice)
    check(proxy.mcpURL.hasSuffix("/mcp?groups=-web_read"), "switched on again it has the same tools left out")
    ChatProxy.setAgentTool("web_search", on: false, in: choice[0], of: choice)
    check(ChatProxy.agentGroups == ["station"], "a group without its last tool goes off")
    ChatProxy.setAgentGroup("web", on: true, of: choice)
    check(proxy.mcpURL.hasSuffix("/mcp"), "and comes back whole")
    ChatProxy.agentGroups = groupsSaved
    ChatProxy.agentToolsOff = offSaved
    // the agent configs below are written with every group the station offers
    ChatProxy.agentGroups = nil
    ChatProxy.agentToolsOff = []

    // agent-config.py writes pi and OpenCode configs through the proxy, into a home of its own
    let tmp = FileManager.default.temporaryDirectory.appendingPathComponent("agent-check-\(getpid())")
    try FileManager.default.createDirectory(at: tmp.appendingPathComponent(".pi/agent"), withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmp) }
    // the user's own data first: nothing of theirs may be lost by a write or taken by a remove
    func seed(_ path: String, _ object: [String: Any]) throws {
        let url = tmp.appendingPathComponent(path)
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try JSONSerialization.data(withJSONObject: object).write(to: url)
    }
    try seed(".pi/agent/models.json",
             ["providers": ["mine": ["baseUrl": "http://example.invalid/v1", "models": [] as [Any]]]])
    try seed(".pi/agent/settings.json",
             ["theme": "dark", "defaultProvider": "mine", "defaultModel": "m1",
              "compaction": ["enabled": true, "reserveTokens": 1000]])
    try seed(".config/opencode/opencode.json",
             ["theme": "x", "model": "mine/m1", "compaction": ["auto": false],
              "agents": ["build": ["temperature": 0.1, "model": "mine/m2"]]])
    let runConfig = { (extra: [String]) throws -> Int32 in
        let q = Process()
        q.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        q.arguments = ["-I", "Resources/agent-config.py"] + extra
        q.environment = ["HOME": tmp.path, "PATH": "/usr/bin:/bin",
                         "VERSO_CONFIG": tmp.appendingPathComponent(".config/verso/config.json").path, "VERSO_DECK_KEY": proxy.key]
        q.standardOutput = FileHandle.nullDevice
        try q.run()
        q.waitUntilExit()
        return q.terminationStatus
    }
    let first = try runConfig(["--url", proxy.url, "--mcp", proxy.mcpURL, "--only-existing", "pi", "opencode"])
    let read = { (path: String) in
        (try? Data(contentsOf: tmp.appendingPathComponent(path))).flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
    }
    let strata = (read(".pi/agent/models.json")?["providers"] as? [String: Any])?["verso"] as? [String: Any]
    check(first == 0 && strata?["baseUrl"] as? String == proxy.url && strata?["apiKey"] as? String == proxy.key,
          "agent-config.py points pi at the proxy with its key")
    check(read(".pi/agent/settings.json")?["defaultModel"] as? String == models?.first?["id"] as? String,
          "pi's default model is the station's")
    let verso = (read(".pi/agent/mcp.json")?["mcpServers"] as? [String: Any])?["verso"] as? [String: Any]
    check(verso?["url"] as? String == proxy.mcpURL
          && (verso?["headers"] as? [String: String])?["Authorization"] == "Bearer \(proxy.key)",
          "pi gets the MCP server with web search")
    let oc = read(".config/opencode/opencode.json")
    let ocBuild = ((oc?["agents"] as? [String: Any])?["build"] as? [String: Any])
    check((oc?["providers"] as? [String: Any])?["verso"] != nil && (ocBuild?["temperature"] as? Double) == 0.1,
          "OpenCode is configured next to the user's own settings")
    let genModels = ((oc?["providers"] as? [String: Any])?["verso"] as? [String: Any])?["models"] as? [String: Any]
    let genVariants = ((genModels?["chat"] as? [String: Any])?["variants"]) as? [[String: Any]]
    check(genVariants?.compactMap { $0["id"] as? String } == ["low", "medium", "high"]
          && !(genVariants ?? []).contains { ($0["body"] as? [String: Any])?["reasoning_budget_tokens"] != nil }
          && (oc?["model"] as? String) == "verso/chat#medium" && oc?["permission"] == nil,
          "without agents.json the reasoning levels are OpenAI's and no permission is written")
    let piSet = read(".pi/agent/settings.json")
    let piComp = piSet?["compaction"] as? [String: Any]
    let piOver = piComp?["modelOverrides"] as? [String: Any]
    check(piSet?["theme"] as? String == "dark" && (piComp?["reserveTokens"] as? Int) == 1000
          && piOver?["verso/" + (models?.first?["id"] as? String ?? "")] != nil,
          "pi's compaction is per model, the user's compaction keys stay")
    // with agents.json in the folder of VERSO_CONFIG its levels, budgets and threshold are used
    try seed(".config/verso/agents.json",
             ["reasoning": ["levels": ["off", "low", "high", "xhigh"], "default": "high",
                            "budgets": ["high": 8192]] as [String: Any],
              "compaction": ["max_tokens": 1000, "keep_tokens": 500] as [String: Any]])
    let again = try runConfig(["--url", proxy.url, "--mcp", proxy.mcpURL, "--only-existing",
                               "pi", "opencode"])
    let agOc = read(".config/opencode/opencode.json")
    let agProvider = (agOc?["providers"] as? [String: Any])?["verso"] as? [String: Any]
    let agModels = agProvider?["models"] as? [String: Any]
    let agVariants = (agModels?["chat"] as? [String: Any])?["variants"] as? [[String: Any]]
    let agHigh = (agVariants ?? []).first { $0["id"] as? String == "high" }
    let agBudget = (agHigh?["body"] as? [String: Any])?["reasoning_budget_tokens"] as? Int
    let agSet = read(".pi/agent/settings.json")
    let agOverrides = (agSet?["compaction"] as? [String: Any])?["modelOverrides"] as? [String: Any]
    let agOver = agOverrides?["verso/" + (models?.first?["id"] as? String ?? "")] as? [String: Any]
    let agPi = (read(".pi/agent/models.json")?["providers"] as? [String: Any])?["verso"] as? [String: Any]
    let agWindow = ((agPi?["models"] as? [[String: Any]])?.first?["contextWindow"] as? Int) ?? 0
    check(again == 0
          && agVariants?.compactMap { $0["id"] as? String } == ["off", "low", "high", "xhigh"]
          && agBudget == 8192
          && (agOc?["model"] as? String) == "verso/chat#high"
          && (agSet?["defaultThinkingLevel"] as? String) == "high"
          && (agOver?["keepRecentTokens"] as? Int) == 500
          && (agOver?["reserveTokens"] as? Int) == agWindow - 1000,
          "agents.json sets the levels, budgets and threshold")
    let removed = try runConfig(["--remove", "--only-existing", "pi", "opencode"])
    check(removed == 0, "--remove runs cleanly: status \(removed)")
    let rmProviders = read(".pi/agent/models.json")?["providers"] as? [String: Any]
    check(rmProviders?["verso"] == nil && rmProviders?["mine"] != nil,
          "--remove takes back pi's provider and keeps the user's")
    let rmSet = read(".pi/agent/settings.json")
    let rmComp = rmSet?["compaction"] as? [String: Any]
    let rmOver = rmComp?["modelOverrides"] as? [String: Any]
    check(rmSet?["defaultProvider"] as? String == "mine" && rmSet?["defaultModel"] as? String == "m1"
          && rmSet?["defaultThinkingLevel"] == nil && (rmOver ?? [:]).keys.allSatisfy { !$0.hasPrefix("verso/") }
          && rmSet?["theme"] as? String == "dark" && (rmComp?["reserveTokens"] as? Int) == 1000,
          "--remove puts back pi's former model and leaves the other settings alone")
    check(((read(".pi/agent/mcp.json")?["mcpServers"] as? [String: Any])?["verso"]) == nil,
          "--remove takes back pi's MCP server")
    let rmOc = read(".config/opencode/opencode.json")
    let rmOcBuild = ((rmOc?["agents"] as? [String: Any])?["build"] as? [String: Any])
    check((rmOc?["providers"] as? [String: Any])?["verso"] == nil && rmOc?["model"] as? String == "mine/m1"
          && rmOc?["compaction"] as? [String: Bool] == ["auto": false] && rmOc?["permission"] == nil
          && rmOc?["theme"] as? String == "x" && (rmOcBuild?["temperature"] as? Double) == 0.1
          && rmOcBuild?["model"] as? String == "mine/m2" && (rmOc?["agents"] as? [String: Any])?["plan"] == nil,
          "--remove takes back OpenCode's keys and puts back the user's")
    // a value the user has changed since the write stays theirs
    let write = ["--url", proxy.url, "pi", "opencode"]
    _ = try runConfig(write)
    var changed = read(".pi/agent/settings.json") ?? [:]
    changed["defaultProvider"] = "other"; changed["defaultModel"] = "m3"
    try seed(".pi/agent/settings.json", changed)
    _ = try runConfig(["--remove", "pi", "opencode"])
    let chosen = read(".pi/agent/settings.json")
    let chosenNow = [chosen?["defaultProvider"] as? String, chosen?["defaultModel"] as? String]
    check(chosenNow == ["other", "m3"],
          "a model chosen after the write is not taken back")
    // comments are lost by a rewrite, and so would be everything if the file counted as empty
    let commented = tmp.appendingPathComponent(".config/opencode/opencode.json")
    let text = "{\n  // my settings\n  \"theme\": \"x\"\n}\n"
    try text.write(to: commented, atomically: true, encoding: .utf8)
    let refused = [try runConfig(write), try runConfig(["--remove", "opencode"])]
    check(refused == [3, 0] && (try? String(contentsOf: commented, encoding: .utf8)) == text,
          "a config with comments is left as it is: \(refused)")
}

/// `/events` through the app's client: the unfinished runs at once, then a run somebody else starts, up to its end.
func runEventChecks(_ c: VersoClient) async throws {
    actor Seen {
        var first: [VersoRun]?
        var changes: [VersoRun] = []
        func add(_ e: VersoClient.RunEvent) {
            switch e {
            case let .now(runs): first = runs
            case let .changed(run): changes.append(run)
            }
        }
    }
    let seen = Seen()
    let watch = Task { try await c.watchRuns { await seen.add($0) } }
    for _ in 0..<30 where await seen.first == nil { try await Task.sleep(nanoseconds: 100_000_000) }
    check(await seen.first != nil, "the run events start with the unfinished runs")
    let run = try await c.createRun(tool: "mock/slow", input: [:])
    for _ in 0..<50 where await seen.changes.isEmpty { try await Task.sleep(nanoseconds: 100_000_000) }
    let listed = try await c.unfinishedRuns()
    check(listed.contains { $0.run_id == run.run_id && $0.tool_id == "mock/slow" }, "the unfinished runs are listed with their tools")
    try await c.cancelRun(run.run_id)
    for _ in 0..<80 where await seen.changes.last?.isFinal != true { try await Task.sleep(nanoseconds: 100_000_000) }
    let last = await seen.changes.last
    check(last?.run_id == run.run_id && last?.status == "cancelled", "a cancelled run comes as an event: \(last?.status ?? "none")")
    // U+2028, a soft line break of macOS: JSON has it as it is, and it does not end a line of the stream
    let soft = try await c.createRun(tool: "verso/web-search", input: ["q": "one\u{2028}two"])
    for _ in 0..<50 where await !seen.changes.contains(where: { $0.run_id == soft.run_id && $0.isFinal }) {
        try await Task.sleep(nanoseconds: 100_000_000)
    }
    check(await seen.changes.contains { $0.run_id == soft.run_id && $0.isFinal }, "a run with a soft line break in its text is heard to its end")
    watch.cancel()
    try await c.cancelRun(try await c.createRun(tool: "mock/slow", input: [:]).run_id)
    try await Task.sleep(nanoseconds: 1_500_000_000)
    let ended = try await c.finishedRuns()
    check(ended.first?.status == "cancelled" && ended.allSatisfy(\.isFinal), "the finished runs are listed, the newest first")
    check(ended.contains { $0.artifacts?.isEmpty == false && $0.finished_at != nil }, "the finished runs come with their files and time")
}

/// `/station/stream` through the app's client: the state at once, then a change as it happens.
func stationStreamChecks(_ c: VersoClient) async throws {
    actor Seen {
        var stations: [Station] = []
        func add(_ s: Station) { stations.append(s) }
    }
    let seen = Seen()
    let watch = Task { try await c.watchStation { await seen.add($0) } }
    for _ in 0..<30 where await seen.stations.isEmpty { try await Task.sleep(nanoseconds: 100_000_000) }
    let first = await seen.stations
    check(first.count == 1, "the station stream starts with the state")
    guard let chat = first.first?.engine(kind: "chat") else { watch.cancel(); return }
    let started = Date()
    _ = try await c.start(chat.engine_id, preset: chat.presets.first?.preset_id, confirm: true)
    for _ in 0..<50 where await seen.stations.last?.engine(kind: "chat")?.on != true {
        try await Task.sleep(nanoseconds: 100_000_000)
    }
    let after = await seen.stations
    check(after.last?.engine(kind: "chat")?.on == true,
          "a start comes as an event: \(after.count) events, \(String(format: "%.1f", Date().timeIntervalSince(started))) s")
    watch.cancel()
    _ = try? await c.stop(chat.engine_id, confirm: true)
}
