import AppKit
import SwiftUI
import UniformTypeIdentifiers

// MARK: - what a run gave

/// A finished run as the window shows it: files and text for a person, the station's JSON for the details.
struct DeckResult {
    let run: VersoRun
    let title: String
    /// The text to read: the result's own, else the one in `textFile`, which is still to be loaded
    var text: String?
    let textFile: VersoRun.Artifact?
    /// Short values of the result under the names the tool gives them
    let facts: [(name: String, value: String)]
    let details: String
    let input: [String: Any]
    /// The input names files of the station: they have to be chosen again
    let hadFiles: Bool

    /// `json` — the answer of `/runs/{id}`, the only one that carries the result.
    init(run: VersoRun, json: [String: Any], tool: VersoTool?) {
        self.run = run
        title = tool?.title ?? run.tool_id ?? run.run_id
        input = json["input"] as? [String: Any] ?? [:]
        hadFiles = input.values.contains { Self.isFile($0) || ($0 as? [Any])?.contains(where: Self.isFile) == true }
        let result = json["result"] ?? NSNull()
        let fields = result as? [String: Any] ?? [:]
        let long = { (s: String) in s.count > 80 || s.contains("\n") }
        let clean = { (s: String) in s.trimmingCharacters(in: .whitespacesAndNewlines) }
        facts = fields.sorted { $0.key < $1.key }.compactMap { key, value in
            guard let value = Self.short(value).map(clean), !value.isEmpty, !long(value) else { return nil }
            return (tool?.results[key] ?? key, value)
        }
        var texts = fields.sorted { $0.key < $1.key }.compactMap { ($0.value as? String).map(clean) }.filter(long)
        if let whole = result as? String { texts = [clean(whole)] }
        if texts.isEmpty { texts = fields.sorted { $0.key < $1.key }.flatMap { Self.items($0.value) } }
        text = texts.isEmpty ? nil : texts.joined(separator: "\n\n")
        textFile = text != nil ? nil : (run.artifacts ?? []).first { Self.isText($0.media_type) && $0.size < 1_000_000 }
        var parts = [run.run_id]
        // the station's sentence is general, its technical text says what exactly went wrong
        if let error = run.error { parts.append(error.code + ": " + error.message) }
        for (name, value) in [("input", json["input"]), ("result", json["result"])] {
            guard let value, !(value is NSNull), let data = try? JSONSerialization.data(
                withJSONObject: value, options: [.prettyPrinted, .fragmentsAllowed, .sortedKeys, .withoutEscapingSlashes]) else { continue }
            parts.append(name + " = " + String(decoding: data, as: UTF8.self))
        }
        details = parts.joined(separator: "\n\n")
    }

    static func isText(_ type: String) -> Bool { type.hasPrefix("text/") || type == "application/x-subrip" }

    private static func isFile(_ value: Any) -> Bool {
        let fields = value as? [String: Any]
        return fields?["upload_id"] != nil || fields?["artifact_id"] != nil
    }

    private static func short(_ value: Any) -> String? {
        if let text = value as? String { return text }
        guard let number = value as? NSNumber else { return nil }
        return CFGetTypeID(number) == CFBooleanGetTypeID() ? L(number.boolValue ? "result.yes" : "result.no") : number.stringValue
    }

    /// The texts of a list, such as the pages a tool has read: of each item the short ones first, its title and address.
    private static func items(_ value: Any) -> [String] {
        (value as? [Any] ?? []).compactMap { item in
            if let text = item as? String { return text }
            let texts = (item as? [String: Any] ?? [:]).values.compactMap { $0 as? String }.filter { !$0.isEmpty }
            return texts.isEmpty ? nil : texts.sorted { ($0.count, $0) < ($1.count, $1) }.joined(separator: "\n")
        }
    }

    /// May the file be opened with a click? What opens it goes by the name, and the name is the station's word: only
    /// kinds that nothing runs. An SVG opens in the browser and may have a script inside.
    static func opens(_ name: String) -> Bool {
        guard let type = UTType(filenameExtension: (name as NSString).pathExtension) else { return false }
        let safe: [UTType] = [.image, .audio, .movie, .pdf, .plainText, .json]
        return safe.contains { type.conforms(to: $0) } && ![UTType.script, .sourceCode, .executable, .svg].contains { type.conforms(to: $0) }
    }

    /// The name a file is saved under: no folders and nothing hidden.
    static func fileName(_ name: String) -> String {
        let last = String((name as NSString).lastPathComponent.drop { $0 == "." || $0 == "/" })
        return last.isEmpty ? "file" : last
    }

    /// A downloaded file to its place, over what is there: whole or not at all. To another disk it is a copy, which takes
    /// a while for a video: off the main thread, and first under another name next to the place.
    static func put(_ file: URL, at target: URL) async throws {
        try await Task.detached {
            let fm = FileManager.default
            let near = target.deletingLastPathComponent().appendingPathComponent(".verso-" + UUID().uuidString)
            defer { try? fm.removeItem(at: near) }
            try fm.moveItem(at: file, to: near)
            // the temporary file was for its owner only; this one is a file like the others there
            try? fm.setAttributes([.posixPermissions: 0o644], ofItemAtPath: near.path)
            guard rename(near.path, target.path) == 0 else {
                throw CocoaError(.fileWriteUnknown, userInfo: [NSFilePathErrorKey: target.path, NSUnderlyingErrorKey: POSIXError(.init(rawValue: errno) ?? .EIO)])
            }
        }.value
    }
}

// MARK: - recent runs

extension AppDelegate {
    /// Finished runs for the menu. The web pages and searches of an agent leave no files and would push out everything
    /// else, so runs without files are apart, except those started here.
    var recentSorted: (shown: [VersoRun], rest: [VersoRun]) {
        // the station lists them by their start, and a long one ends after those started later
        let recentRuns = self.recentRuns.sorted { ($0.finished_at ?? "") > ($1.finished_at ?? "") }
        let shown = recentRuns.filter { $0.artifacts?.isEmpty == false || ownRuns.contains($0.run_id) }
        let ids = Set(shown.map(\.run_id))
        return (Array(shown.prefix(10)), Array(recentRuns.filter { !ids.contains($0.run_id) }.prefix(15)))
    }

    func remember(_ run: VersoRun) {
        recentRuns.removeAll { $0.run_id == run.run_id }
        recentRuns.insert(run, at: 0)
        recentRuns = Array(recentRuns.prefix(100))
    }

    func addRecent(_ client: VersoClient) {
        guard !recentRuns.isEmpty else { return }
        let (shown, rest) = recentSorted
        let list = NSMenu()
        list.autoenablesItems = false
        shown.forEach { list.addItem(recentRow($0, client)) }
        if !rest.isEmpty {
            let others = NSMenu()
            others.autoenablesItems = false
            rest.forEach { others.addItem(recentRow($0, client)) }
            if !shown.isEmpty { list.addItem(.separator()) }
            list.addItem(withTitle: L("deck.noFiles"), action: nil, keyEquivalent: "").submenu = others
        }
        menu.addItem(withTitle: L("deck.results"), action: nil, keyEquivalent: "").submenu = list
    }

    private func recentRow(_ run: VersoRun, _ client: VersoClient) -> NSMenuItem {
        let tool = catalog.first { $0.tool_id == run.tool_id }?.title ?? run.tool_id ?? run.run_id
        let what = run.artifacts?.first?.name ?? run.input?.text
        let end = [run.status == "succeeded" ? nil : L("deck." + run.status), run.finished_at.map { activityTime($0) }]
            .compactMap { $0 }.joined(separator: " · ")
        let row = { [$0, tool, end].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ") }
        let item = command(what.map { row(fit($0, beside: row(""), in: 480)) } ?? row(nil)) { self.showResult(run.run_id, client) }
        item.toolTip = what
        return item
    }

    // MARK: the window

    func showResult(_ id: String, _ client: VersoClient) {
        Task {
            do {
                let data = try await client.request("/runs/" + id)
                let run = try JSONDecoder().decode(VersoRun.self, from: data)
                let json = try JSONSerialization.jsonObject(with: data) as? [String: Any] ?? [:]
                let tool = catalog.first { $0.tool_id == run.tool_id }
                present(DeckResultModel(self, DeckResult(run: run, json: json, tool: tool), client))
            } catch { notify((error as? VersoError)?.text ?? error.localizedDescription) }
        }
    }

    /// One window: the next result takes the place of the last one. It blocks nothing and stays until it is closed.
    private func present(_ model: DeckResultModel) {
        let window = resultWindow ?? NSWindow(contentRect: NSRect(x: 0, y: 0, width: 520, height: 480),
                                              styleMask: [.titled, .closable, .resizable, .miniaturizable], backing: .buffered, defer: false)
        if resultWindow == nil {
            window.isReleasedWhenClosed = false
            window.contentMinSize = NSSize(width: 420, height: 260)
            if !window.setFrameUsingName("DeckResult") { window.center() }
            window.setFrameAutosaveName("DeckResult")
            resultWindow = window
        }
        window.title = model.result.title
        window.contentView = NSHostingView(rootView: DeckResultView(model: model))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        model.load()
    }

    /// The form of the tool with the values of this run; its files are to be chosen again.
    func repeatRun(_ result: DeckResult, _ client: VersoClient) {
        guard current(client), let tool = catalog.first(where: { $0.tool_id == result.run.tool_id }), tool.available else {
            notify(L("result.noTool", result.title)); return
        }
        guard busy == nil else { notify(L("result.busy")); return }
        let note = result.hadFiles ? tool.summary + "\n" + L("result.pickAgain") : tool.summary
        guard let input = deckForm(title: tool.title, summary: note, schema: tool.schema, values: result.input),
              current(client) else { return }
        launch(tool, input: input)
    }
}

@MainActor
final class DeckResultModel: ObservableObject {
    @Published var result: DeckResult
    @Published var picture: NSImage?
    @Published var loading: String?      // the file on its way
    @Published var problem: String?
    private unowned let app: AppDelegate
    private let client: VersoClient

    init(_ app: AppDelegate, _ result: DeckResult, _ client: VersoClient) {
        self.app = app
        self.result = result
        self.client = client
    }

    /// The first picture and the text of a file, for the eyes only: nothing is saved.
    func load() {
        if let file = result.run.artifacts?.first(where: { $0.media_type.hasPrefix("image/") && $0.size < 30_000_000 }) {
            Task { picture = (try? await client.artifact(file.artifact_id)).flatMap(NSImage.init(data:)) }
        }
        if let file = result.textFile {
            Task { result.text = (try? await client.artifact(file.artifact_id)).map { String(decoding: $0, as: UTF8.self) } }
        }
    }

    /// Into the folder of the pictures, then with the program for its kind.
    func open(_ file: VersoRun.Artifact) {
        fetch(file) { got in
            let picture = file.media_type.hasPrefix("image/")
            let name = picture ? pictureName(file.name, try Data(contentsOf: got, options: .mappedIfSafe)) : DeckResult.fileName(file.name)
            guard let name, DeckResult.opens(name) else { throw VersoError(kind: .server, code: nil, text: L("result.cannotOpen")) }
            let folder = URL(fileURLWithPath: outDir)
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            let url = freeFile(name, in: folder)
            try await DeckResult.put(got, at: url)
            NSWorkspace.shared.open(url)
        }
    }

    func save(_ file: VersoRun.Artifact) {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = DeckResult.fileName(file.name)
        panel.begin { answer in
            guard answer == .OK, let url = panel.url else { return }
            MainActor.assumeIsolated { self.fetch(file) { try await DeckResult.put($0, at: url) } }
        }
    }

    private func fetch(_ file: VersoRun.Artifact, _ body: @escaping (URL) async throws -> Void) {
        guard loading == nil else { return }
        loading = file.artifact_id
        problem = nil
        Task {
            let got = FileManager.default.temporaryDirectory.appendingPathComponent("verso-" + UUID().uuidString)
            do {
                try await client.download(file.artifact_id, to: got)
                try await body(got)
            } catch { problem = (error as? VersoError)?.text ?? error.localizedDescription }
            try? FileManager.default.removeItem(at: got)
            loading = nil
        }
    }

    func again() { app.repeatRun(result, client) }
}

struct DeckResultView: View {
    @ObservedObject var model: DeckResultModel
    @ViewState private var details = false

    private var result: DeckResult { model.result }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    status
                    if let error = result.run.error { Text(error.shown).foregroundColor(.red).textSelection(.enabled) }
                    if let picture = model.picture {
                        Image(nsImage: picture).resizable().scaledToFit().frame(maxWidth: .infinity, maxHeight: 280)
                            .accessibilityLabel(result.run.artifacts?.first?.name ?? "")
                    }
                    if let files = result.run.artifacts, !files.isEmpty { fileList(files) }
                    if let problem = model.problem { Text(problem).foregroundColor(.red) }
                    ForEach(result.facts, id: \.name) { fact in
                        HStack(alignment: .firstTextBaseline) {
                            Text(fact.name).foregroundColor(.secondary)
                            Spacer(minLength: 16)
                            Text(fact.value).textSelection(.enabled)
                        }
                    }
                    if let text = result.text { reading(text) }
                    DisclosureGroup(L("result.details"), isExpanded: $details) {
                        Text(result.details).font(.system(size: 11, design: .monospaced)).textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading).padding(.top, 6)
                    }
                }
                .padding(20)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            Divider()
            HStack {
                Button(L("result.again")) { model.again() }
                Spacer()
                if let text = result.text { Button(L("result.copyText")) { copyText(text) } }
            }
            .padding(12)
        }
        .frame(minWidth: 420, minHeight: 260)
    }

    private var status: some View {
        let good = result.run.status == "succeeded"
        let time = result.run.finished_at.map { activityTime($0) }
        return Label([L("deck." + result.run.status), time].compactMap { $0 }.joined(separator: " · "),
                     systemImage: good ? "checkmark.circle.fill" : result.run.status == "failed" ? "xmark.octagon.fill" : "slash.circle")
            .foregroundColor(good ? .green : result.run.status == "failed" ? .red : .secondary)
            .font(.headline)
    }

    private func fileList(_ files: [VersoRun.Artifact]) -> some View {
        VStack(spacing: 0) {
            ForEach(files, id: \.artifact_id) { file in
                HStack {
                    VStack(alignment: .leading, spacing: 1) {
                        Text(file.name).lineLimit(1).truncationMode(.middle).help(file.name)
                        Text(ByteCountFormatter.string(fromByteCount: file.size, countStyle: .file))
                            .font(.caption).foregroundColor(.secondary)
                    }
                    Spacer()
                    if model.loading == file.artifact_id { ProgressView().controlSize(.small) }
                    if DeckResult.opens(file.name) || (file.media_type.hasPrefix("image/") && !file.media_type.contains("svg")) { Button(L("result.open")) { model.open(file) } }
                    Button(L("deck.save")) { model.save(file) }
                }
                .disabled(model.loading != nil)
                .padding(.vertical, 6)
                if file.artifact_id != files.last?.artifact_id { Divider() }
            }
        }
        .padding(.horizontal, 12).padding(.vertical, 4)
        .background(RoundedRectangle(cornerRadius: 8).fill(Color(nsColor: .controlBackgroundColor)))
    }

    private func reading(_ text: String) -> some View {
        // the whole of a book would hold the window up: the file has the rest
        let shown = text.count > 20_000 ? String(text.prefix(20_000)) + "…" : text
        return Text(shown).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
    }
}
