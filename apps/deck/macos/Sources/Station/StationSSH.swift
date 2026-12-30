import AppKit

/// SSH to the station with the system ssh: a terminal and forwards to the web pages that listen only on the station.
/// The host is the station's address in the profile; the user, the key and a jump host come from ~/.ssh/config.
enum StationSSH {
    /// The host of a station address. The address may come from a pairing link, so only a plain name or IP passes:
    /// it goes into a shell script and must not read as an ssh option.
    static func host(of address: String) -> String? {
        guard var host = URLComponents(string: address)?.host else { return nil }
        if host.hasPrefix("[") && host.hasSuffix("]") { host = String(host.dropFirst().dropLast()) }
        let allowed = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-_:")
        guard !host.isEmpty, !host.hasPrefix("-"), host.unicodeScalars.allSatisfy(allowed.contains) else { return nil }
        return host
    }

    /// The hosts to try: the address that answered last, then the others of the profile.
    static func hosts(_ last: String?, _ urls: [String]) -> [String] {
        var out: [String] = []
        for host in ([last].compactMap { $0 } + urls).compactMap(host(of:)) where !out.contains(host) { out.append(host) }
        return out
    }

    static func script(_ host: String) -> String { "#!/bin/bash\nclear\nexec /usr/bin/ssh -- '\(host)'\n" }

    /// `command` on the station in the same window, with a terminal for sudo to ask the password; `after` is said here
    /// if it went well.
    static func script(_ host: String, running command: String, after: String) -> String {
        func quoted(_ s: String) -> String { "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'" }
        return "#!/bin/bash\nclear\nprintf '%s\\n\\n' \(quoted("\(host)$ \(command)"))\n"
            + "/usr/bin/ssh -t -- '\(host)' \(quoted(command)) && printf '\\n%s\\n' \(quoted(after))\n"
    }

    /// A .command file opens in Terminal without asking for permission to control other apps.
    static func openTerminal(_ host: String) -> Bool { open(script(host), "station-ssh.command") }

    static func openTerminal(_ host: String, running command: String, after: String) -> Bool {
        open(script(host, running: command, after: after), "station-update.command")
    }

    private static func open(_ script: String, _ name: String) -> Bool {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("verso")
        let file = dir.appendingPathComponent(name)
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            try script.write(to: file, atomically: true, encoding: .utf8)
            try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: file.path)
        } catch { return false }
        return NSWorkspace.shared.open(file)
    }

    private static let queue = DispatchQueue(label: "verso.station-ssh")

    /// Makes the station's `port` reachable on this Mac and returns the local port; nil — no host let us in. Blocks for
    /// seconds. The connection outlives Deck: after a relaunch it is found by its socket, and asking for a forward that
    /// is already there succeeds. The local port is the same number, so that the page keeps its browser data; if
    /// another program holds it (another tunnel) — always the same spare one.
    static func forward(_ port: Int, hosts: [String]) -> Int? {
        queue.sync {
            for host in hosts {
                if ["localhost", "127.0.0.1", "::1"].contains(host) { return port }
                guard connect(host) else { continue }
                for local in [port, port + 10_000]
                where ssh(["-O", "forward", "-L", "\(local):127.0.0.1:\(port)"], host) { return local }
            }
            return nil
        }
    }

    private static func connect(_ host: String) -> Bool {
        if ssh(["-O", "check"], host) { return true }
        let dir = home + "/.ssh"
        try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        // BatchMode: nobody is there to answer about the station's key or a password — the terminal is for that.
        // ServerAlive: a connection that died in the Mac's sleep goes away in half a minute
        return ssh(["-f", "-N", "-M", "-o", "ControlPersist=yes", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5",
                    "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=2"], host)
    }

    private static func ssh(_ args: [String], _ host: String) -> Bool {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/ssh")
        p.arguments = ["-o", "ControlPath=\(home)/.ssh/verso-deck-%C"] + args + ["--", host]
        // not a pipe: the connection in the background would hold it open
        p.standardInput = FileHandle.nullDevice
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        do { try p.run() } catch { return false }
        p.waitUntilExit()
        return p.terminationStatus == 0
    }
}
