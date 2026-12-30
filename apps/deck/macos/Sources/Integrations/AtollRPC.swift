// An Atoll client over JSON-RPC 2.0 via WebSocket (ws://127.0.0.1:9020). Atoll's other way in, XPC, doesn't
// work with the built app: its Mach service isn't registered in launchd, while the WebSocket server always listens.
// The messages are Deck's own types (AtollModels.swift).
import AppKit

struct AtollRPCError: LocalizedError {
    let code: Int
    let message: String
    var errorDescription: String? { message }
}

@MainActor
final class AtollRPC {
    static let url = URL(string: "ws://127.0.0.1:9020")!
    let bundleID = Bundle.main.bundleIdentifier ?? "io.github.gess32.verso.deck"

    private var task: URLSessionWebSocketTask?
    private var nextID = 0
    private var waiters: [String: CheckedContinuation<[String: Any], Error>] = [:]
    private var dismissHandlers: [String: () -> Void] = [:]   // "activity:<id>" / "notch:<id>"

    var isAtollInstalled: Bool {
        NSWorkspace.shared.urlForApplication(withBundleIdentifier: AtollBridge.atollID) != nil
            || FileManager.default.fileExists(atPath: "/Applications/Atoll.app")
    }

    /// Close the connection (Atoll restarted) — the next call opens a new one.
    func reset() {
        task?.cancel(with: .goingAway, reason: nil)
        task = nil
        failAll(AtollRPCError(code: -1, message: L("atoll.closed")))
    }

    // MARK: API

    func checkAuthorization() async throws -> Bool {
        try await call("atoll.checkAuthorization")["authorized"] as? Bool ?? false
    }
    func requestAuthorization() async throws -> Bool {
        try await call("atoll.requestAuthorization")["authorized"] as? Bool ?? false
    }
    func presentLiveActivity(_ d: NotchActivity) async throws {
        _ = try await call("atoll.presentLiveActivity", descriptor: d)
    }
    func updateLiveActivity(_ d: NotchActivity) async throws {
        _ = try await call("atoll.updateLiveActivity", descriptor: d)
    }
    func dismissLiveActivity(activityID: String) async throws {
        _ = try await call("atoll.dismissLiveActivity", params: ["activityID": activityID])
    }
    func presentNotchExperience(_ d: NotchTab) async throws {
        _ = try await call("atoll.presentNotchExperience", descriptor: d)
    }
    func updateNotchExperience(_ d: NotchTab) async throws {
        _ = try await call("atoll.updateNotchExperience", descriptor: d)
    }
    func dismissNotchExperience(experienceID: String) async throws {
        _ = try await call("atoll.dismissNotchExperience", params: ["experienceID": experienceID])
    }
    /// Keep the open notch from closing while our native menu is shown over it (the cursor leaves the
    /// notch area on its way to the menu). Atoll without this method answers "method not found" — ignored.
    /// Sent right away without awaiting the reply, so the hold is on its way before the menu opens.
    func setNotchAutoCloseSuppressed(experienceID: String, _ suppressed: Bool) {
        send("atoll.setNotchAutoCloseSuppressed", params: ["experienceID": experienceID, "suppressed": suppressed])
    }
    func onActivityDismiss(activityID: String, callback: @escaping () -> Void) {
        dismissHandlers["activity:\(activityID)"] = callback
    }
    func onNotchExperienceDismiss(experienceID: String, callback: @escaping () -> Void) {
        dismissHandlers["notch:\(experienceID)"] = callback
    }

    // MARK: transport

    private func call<D: Encodable>(_ method: String, descriptor: D) async throws -> [String: Any] {
        let data = try JSONEncoder().encode(descriptor)
        let obj = try JSONSerialization.jsonObject(with: data)
        return try await call(method, params: ["descriptor": obj])
    }

    private func request(_ method: String, params: [String: Any]) throws -> (id: String, text: String) {
        nextID += 1
        let id = String(nextID)
        var p = params
        p["bundleIdentifier"] = bundleID
        let req: [String: Any] = ["jsonrpc": "2.0", "method": method, "params": p, "id": id]
        return (id, String(decoding: try JSONSerialization.data(withJSONObject: req), as: UTF8.self))
    }

    /// Fire and forget: the reply finds no waiter and is dropped.
    private func send(_ method: String, params: [String: Any]) {
        guard let (_, text) = try? request(method, params: params) else { return }
        connect().send(.string(text)) { _ in }
    }

    private func call(_ method: String, params: [String: Any] = [:]) async throws -> [String: Any] {
        let t = connect()
        let (id, text) = try request(method, params: params)
        return try await withCheckedThrowingContinuation { cont in
            waiters[id] = cont
            t.send(.string(text)) { error in
                guard let error else { return }
                Task { @MainActor in self.finish(id, .failure(error)) }
            }
            // Atoll didn't answer in 5 s — don't hang
            DispatchQueue.main.asyncAfter(deadline: .now() + 5) {
                MainActor.assumeIsolated {
                    self.finish(id, .failure(AtollRPCError(code: -2, message: L("atoll.noResponse"))))
                }
            }
        }
    }

    private func connect() -> URLSessionWebSocketTask {
        if let task, task.state == .running { return task }
        let t = URLSession.shared.webSocketTask(with: Self.url)
        task = t
        t.resume()
        receive(t)
        return t
    }

    private func receive(_ t: URLSessionWebSocketTask) {
        t.receive { result in
            Task { @MainActor in
                guard t === self.task else { return }
                switch result {
                case .failure(let error):
                    self.task = nil
                    self.failAll(error)
                case .success(let msg):
                    var data: Data?
                    switch msg {
                    case .string(let s): data = Data(s.utf8)
                    case .data(let d): data = d
                    @unknown default: break
                    }
                    if let data, let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
                        self.handle(obj)
                    }
                    self.receive(t)
                }
            }
        }
    }

    private func handle(_ obj: [String: Any]) {
        if let id = obj["id"] as? String {
            if let err = obj["error"] as? [String: Any] {
                finish(id, .failure(AtollRPCError(code: err["code"] as? Int ?? 0, message: err["message"] as? String ?? L("atoll.error"))))
            } else {
                finish(id, .success(obj["result"] as? [String: Any] ?? [:]))
            }
            return
        }
        // Notifications: atoll.activityDidDismiss / atoll.notchExperienceDidDismiss
        let params = obj["params"] as? [String: Any] ?? [:]
        switch obj["method"] as? String {
        case "atoll.activityDidDismiss":
            if let id = params["activityID"] as? String { dismissHandlers["activity:\(id)"]?() }
        case "atoll.notchExperienceDidDismiss":
            if let id = params["experienceID"] as? String { dismissHandlers["notch:\(id)"]?() }
        default: break
        }
    }

    private func finish(_ id: String, _ result: Result<[String: Any], Error>) {
        guard let cont = waiters.removeValue(forKey: id) else { return }
        cont.resume(with: result)
    }

    private func failAll(_ error: Error) {
        let all = waiters
        waiters = [:]
        for (_, c) in all { c.resume(throwing: error) }
    }
}
