// A small HTTP server on 127.0.0.1 for the Atoll tab: the page in the tab (a WKWebView inside Atoll) may reach only
// localhost, so its buttons call this server, and it calls the Verso API (Verso.swift).
// The port is random and every request carries a random token — other pages in a browser cannot start anything.
import Foundation
import Network

final class LocalServer {
    let token: String = (0..<16).map { _ in String(format: "%02x", UInt8.random(in: 0...255)) }.joined()
    private(set) var port: UInt16 = 0
    /// (path, parameters) → (HTTP status, body, Content-Type; nil — JSON). Called on the main thread.
    var handler: ((String, [String: String]) -> (Int, Data, String?))?
    var onReady: (() -> Void)?
    private var listener: NWListener?

    func start() {
        let params = NWParameters.tcp
        params.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        params.acceptLocalOnly = true
        guard let l = try? NWListener(using: params) else { return }
        l.stateUpdateHandler = { [weak self, weak l] state in
            if case .ready = state, let self, let p = l?.port {
                self.port = p.rawValue
                self.onReady?()
            }
        }
        l.newConnectionHandler = { [weak self] conn in self?.serve(conn) }
        l.start(queue: .main)
        listener = l
    }

    private func serve(_ conn: NWConnection) {
        conn.start(queue: .main)
        receive(conn, buffer: Data())
    }

    private func receive(_ conn: NWConnection, buffer: Data) {
        conn.receive(minimumIncompleteLength: 1, maximumLength: 16384) { [weak self] data, _, done, error in
            guard let self else { conn.cancel(); return }
            var buf = buffer
            if let data { buf.append(data) }
            if let end = buf.range(of: Data("\r\n\r\n".utf8)) {
                self.respond(conn, head: String(decoding: buf[..<end.lowerBound], as: UTF8.self))
            } else if error != nil || done || buf.count > 32768 {
                conn.cancel()
            } else {
                self.receive(conn, buffer: buf)
            }
        }
    }

    private func respond(_ conn: NWConnection, head: String) {
        // "POST /do?t=…&a=startChat&p=fast HTTP/1.1"
        let first = head.split(separator: "\r\n").first.map(String.init) ?? ""
        let parts = first.split(separator: " ")
        var code = 400
        var body = Data()
        var type: String?
        if parts.count >= 2 {
            let method = String(parts[0])
            let comps = URLComponents(string: "http://127.0.0.1" + parts[1])
            var query: [String: String] = [:]
            for item in comps?.queryItems ?? [] { query[item.name] = item.value ?? "" }
            if method == "OPTIONS" {
                code = 204
            } else if query["t"] != token {
                code = 403
            } else if let handler {
                (code, body, type) = handler(comps?.path ?? "/", query)
            }
        }
        var h = "HTTP/1.1 \(code) \(code < 400 ? "OK" : "Error")\r\n"
        h += "Content-Type: \(type ?? "application/json; charset=utf-8")\r\n"
        h += "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST\r\n"
        h += "Cache-Control: no-store\r\nContent-Length: \(body.count)\r\nConnection: close\r\n\r\n"
        conn.send(content: Data(h.utf8) + body, completion: .contentProcessed { _ in conn.cancel() })
    }
}
