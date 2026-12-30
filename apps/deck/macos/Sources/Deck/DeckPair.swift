import AppKit
import SwiftUI

// MARK: - rights of this device

/// What the station does not let this device do, of the things Deck offers. A right it does not ask for is no loss.
enum DeckRights {
    /// The permission as `verso devices edit --allow` takes it, and the key of its name for a person
    static let all = [("station.control", "right.control"), ("tools.run:*", "right.tools"), ("chat", "right.chat"),
                      ("stats", "right.stats"), ("runs.all", "right.runs")]

    /// `permissions` — nil from a station that does not tell: it refuses by itself. A station without a driver has
    /// nothing to control, whatever the right.
    static func missing(_ permissions: [String]?, controllable: Bool) -> [(permission: String, name: String)] {
        guard let permissions else { return [] }
        return all.filter { permission, _ in
            switch permission {
            case "station.control": return controllable && !permissions.contains(permission)
            case "tools.run:*": return !permissions.contains { $0.hasPrefix("tools.run") }   // some tools are enough
            default: return !permissions.contains(permission)
            }
        }.map { ($0.0, L($0.1)) }
    }

    /// The command that gives them, for the station. It is to be pasted into a terminal, so an ID of an unexpected form stays out.
    static func command(_ missing: [String], device: String?) -> String {
        let safe = device.flatMap { $0.range(of: "^[A-Za-z0-9][A-Za-z0-9_-]*$", options: .regularExpression) == nil ? nil : $0 }
        return "verso devices edit \(safe ?? "DEVICE_ID")" + missing.map { " --allow " + $0 }.joined()
    }
}

extension AppDelegate {
    /// One row for what this device may not do; a click tells how to allow it.
    func addRights(_ s: PCState) {
        guard let station = s.station else { return }
        let missing = DeckRights.missing(permissions, controllable: station.controllable)
        guard !missing.isEmpty else { return }
        let names = missing.map(\.name).joined(separator: ", ")
        add(L("rights.row", fit(names, beside: L("rights.row", "") + "…")) + "…", "lock") { self.showRights(missing) }
        menu.items.last?.toolTip = names
    }

    private func showRights(_ missing: [(permission: String, name: String)]) {
        let command = DeckRights.command(missing.map(\.permission), device: deviceID)
        let alert = NSAlert()
        alert.messageText = L("rights.title")
        alert.informativeText = missing.map { "• " + $0.name }.joined(separator: "\n") + "\n\n" + L("rights.how")
        let line = NSTextField(wrappingLabelWithString: command)
        line.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
        line.isSelectable = true
        line.frame = NSRect(x: 0, y: 0, width: 260, height: line.sizeThatFits(NSSize(width: 260, height: 400)).height)
        alert.accessoryView = line
        alert.addButton(withTitle: L("deck.copy"))
        alert.addButton(withTitle: L("deck.close"))
        NSApp.activate(ignoringOtherApps: true)
        if alert.runModal() == .alertFirstButtonReturn { copyText(command) }
    }

    /// The page of the chat or of an engine did not open: why it takes SSH, and the terminal, where ssh asks and tells.
    func showSSHHelp() {
        let alert = NSAlert()
        alert.messageText = L("web.noTunnel")
        alert.informativeText = L("web.sshHow")
        alert.addButton(withTitle: L("web.openTerminal"))
        alert.addButton(withTitle: L("deck.close"))
        NSApp.activate(ignoringOtherApps: true)
        if alert.runModal() == .alertFirstButtonReturn { openTerminal() }
    }

    // MARK: pairing

    /// Pair with a station by its link (`verso devices pair`, or "Add device" in the iOS app): a CLI profile is saved.
    func pairStation() {
        let window = pairWindow ?? NSWindow(contentRect: .zero, styleMask: [.titled, .closable], backing: .buffered, defer: false)
        if pairWindow == nil {
            window.title = L("pair.title")
            window.isReleasedWhenClosed = false
            pairWindow = window
        }
        if !window.isVisible {
            let content = NSHostingController(rootView: DeckPairView(model: DeckPairModel(self)))
            content.sizingOptions = .preferredContentSize   // an error makes it taller
            window.contentViewController = content
            window.setContentSize(content.view.fittingSize)
            window.center()
        }
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
    }

    /// The same station paired again replaces its profile; another one gets a free name after its host.
    fileprivate func pair(_ link: PairingLink) async throws {
        let host = URL(string: link.urls[0])?.host ?? "station"
        let names = VersoProfile.names()
        var name = VersoProfile.name(of: link.urls[0]) ?? host, n = 2
        while VersoProfile.name(of: link.urls[0]) == nil && names.contains(name) { name = "\(host)-\(n)"; n += 1 }
        let token = try await VersoClient.redeem(link)
        try Task.checkCancellation()
        try VersoProfile.save(name: name, link: link, token: token)
        notify(L("pair.done", name))
        state = nil
        refresh()
    }
}

func copyText(_ text: String) {
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(text, forType: .string)
}

@MainActor
final class DeckPairModel: ObservableObject {
    @Published var link = "" { didSet { if link != oldValue { problem = nil } } }
    @Published var control = false       // the Mac is to start and stop models too
    @Published var problem: String?
    @Published var pairing = false
    private unowned let app: AppDelegate
    private var task: Task<Void, Never>?

    init(_ app: AppDelegate) {
        self.app = app
        if let s = NSPasteboard.general.string(forType: .string), PairingLink(s) != nil { link = s }
    }

    var command: String { "verso devices pair mac" + (control ? " --role client --allow station.control" : "") }

    func pair() {
        guard !pairing else { return }
        guard let parsed = PairingLink(link) else { problem = L("pair.badLink"); return }
        pairing = true
        problem = nil
        task = Task {
            do {
                try await app.pair(parsed)
                close()
            } catch { problem = (error as? VersoError)?.text ?? error.localizedDescription }
            pairing = false
        }
    }

    private func close() { app.pairWindow?.close() }

    /// Cancelled while the station was asked: nothing is saved.
    func cancel() {
        task?.cancel()
        close()
    }
}

struct DeckPairView: View {
    @ObservedObject var model: DeckPairModel
    @FocusState private var typing: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            step("1", L("pair.onStation")) {
                HStack(alignment: .firstTextBaseline) {
                    Text(model.command).font(.system(size: 12, design: .monospaced)).textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 8)
                    Button(L("deck.copy")) { copyText(model.command) }
                }
                .padding(10)
                .background(RoundedRectangle(cornerRadius: 8).fill(Color(nsColor: .controlBackgroundColor)))
                Toggle(L("pair.control"), isOn: $model.control)
            }
            step("2", L("pair.text")) {
                TextField("", text: $model.link, prompt: Text(verbatim: "verso://pair?url=…"), axis: .vertical)
                    .labelsHidden()
                    .accessibilityLabel(L("pair.text"))
                    .font(.system(size: 12, design: .monospaced)).lineLimit(3, reservesSpace: true)
                    .textFieldStyle(.roundedBorder)
                    .focused($typing)
                    .disabled(model.pairing)
                    .onSubmit { model.pair() }
                if let problem = model.problem {
                    Label(problem, systemImage: "exclamationmark.circle").foregroundColor(.red)
                        .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                }
            }
            Text(L("pair.ssh")).font(.callout).foregroundColor(.secondary).fixedSize(horizontal: false, vertical: true)
            HStack {
                if model.pairing { ProgressView().controlSize(.small) }
                Spacer()
                Button(L("draw.cancel")) { model.cancel() }.keyboardShortcut(.cancelAction)
                Button(L("pair.ok")) { model.pair() }.keyboardShortcut(.defaultAction).disabled(model.link.isEmpty || model.pairing)
            }
        }
        .padding(20)
        .frame(width: 460)
        .onAppear { typing = true }
    }

    private func step<Content: View>(_ number: String, _ title: String, @ViewBuilder _ content: () -> Content) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text(number).font(.headline).foregroundColor(.secondary)
            VStack(alignment: .leading, spacing: 8) {
                Text(title).fixedSize(horizontal: false, vertical: true)
                content()
            }
        }
    }
}
