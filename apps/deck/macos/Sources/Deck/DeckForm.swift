import Foundation
import AppKit

final class FileButton: NSButton {
    /// How many files the field takes; nil for a field that takes one, not a list
    var count: ClosedRange<Int>?
    var urls: [URL] = [] {
        didSet {
            title = urls.count == 1 ? urls[0].lastPathComponent : L("deck.files", urls.count)
            toolTip = urls.map(\.lastPathComponent).joined(separator: "\n")
        }
    }
    @objc func pickFile() {
        let picker = NSOpenPanel()
        picker.allowsMultipleSelection = count != nil
        if picker.runModal() == .OK, !picker.urls.isEmpty { urls = picker.urls }
    }
}

private func deckDefaultText(_ value: Any?) -> String {
    if let text = value as? String { return text }
    if let number = value as? NSNumber { return number.stringValue }
    if let value, JSONSerialization.isValidJSONObject(value),
       let data = try? JSONSerialization.data(withJSONObject: value, options: [.prettyPrinted]),
       let text = String(data: data, encoding: .utf8) { return text }
    return ""
}

/// The fields as the tool's manifest lists them: an object of JSON has no order, so the station names it. Fields it
/// does not name come last.
func deckFields(_ schema: [String: Any]) -> [String] {
    let all = Set(((schema["properties"] as? [String: Any]) ?? [:]).keys)
    var seen = Set<String>()
    let listed = ((schema["x-verso-order"] as? [String]) ?? []).filter { all.contains($0) && seen.insert($0).inserted }
    return listed + all.subtracting(seen).sorted()
}

@MainActor
private func deckField(_ placeholder: String, _ value: String) -> NSTextField {
    let field = NSTextField(string: value)
    field.placeholderString = placeholder
    field.translatesAutoresizingMaskIntoConstraints = false
    field.setContentHuggingPriority(.defaultLow, for: .horizontal)
    return field
}

@MainActor
func deckForm(title: String, summary: String, schema: [String: Any], values: [String: Any] = [:],
              present: @MainActor (NSAlert) -> Bool = { alert in
                  NSApp.activate(ignoringOtherApps: true)
                  return alert.runModal() == .alertFirstButtonReturn
              }) -> [String: Any]? {
    let alert = NSAlert()
    alert.messageText = title
    alert.informativeText = summary
    alert.addButton(withTitle: L("deck.run"))
    alert.addButton(withTitle: L("draw.cancel"))

    let stack = NSStackView()
    stack.orientation = .vertical
    stack.alignment = .leading
    stack.spacing = 6
    stack.edgeInsets = NSEdgeInsets(top: 10, left: 12, bottom: 10, right: 12)
    stack.translatesAutoresizingMaskIntoConstraints = false
    let scroll = NSScrollView()
    scroll.hasVerticalScroller = true
    scroll.borderType = .bezelBorder


    let properties = (schema["properties"] as? [String: Any]) ?? [:]
    let names = deckFields(schema)
    let required = Set((schema["required"] as? [String]) ?? [])
    var controls: [String: NSControl] = [:]

    for name in names {
        let spec = (properties[name] as? [String: Any]) ?? [:]
        let type = (spec["type"] as? String) ?? "string"
        let complex = type == "object" || type == "array" || spec["items"] != nil
        let row = NSStackView()
        row.orientation = .horizontal
        row.spacing = 8
        row.translatesAutoresizingMaskIntoConstraints = false
        row.widthAnchor.constraint(equalToConstant: 350).isActive = true
        let label = (spec["title"] as? String) ?? name
        let value = values[name].flatMap { $0 is NSNull ? nil : $0 } ?? spec["default"]
        row.addArrangedSubview(NSTextField(labelWithString: required.contains(name) ? label + " *" : label))
        let list = (spec["items"] as? [String: Any])?["format"] as? String == "verso-upload"
        if list || spec["format"] as? String == "verso-upload" {
            let button = FileButton()
            if list {
                let least = max(1, spec["minItems"] as? Int ?? 1)
                button.count = least...max(least, spec["maxItems"] as? Int ?? 100)
            }
            button.title = L("deck.pick")
            button.target = button
            button.action = #selector(FileButton.pickFile)
            button.bezelStyle = .rounded
            controls[name] = button
            row.addArrangedSubview(button)
        } else if let options = spec["enum"] as? [Any], !options.isEmpty {
            let popup = NSPopUpButton()
            let texts = options.map { deckDefaultText($0) }
            let titles = spec["x-verso-enum-titles"] as? [String: String] ?? [:]
            // nothing chosen is said, or the first value would go to the tool as if it were the user's choice
            let unset = !required.contains(name) && spec["default"] == nil
            if unset { popup.addItem(withTitle: "—") }
            for (index, option) in options.enumerated() {
                let item = NSMenuItem(title: titles[texts[index]] ?? texts[index], action: nil, keyEquivalent: "")
                item.representedObject = option
                popup.menu?.addItem(item)
            }
            if let index = texts.firstIndex(of: deckDefaultText(value)) {
                popup.selectItem(at: index + (unset ? 1 : 0))
            } else if !texts.isEmpty { popup.selectItem(at: 0) }
            controls[name] = popup
            row.addArrangedSubview(popup)
        } else if type == "boolean" {
            let check = NSButton(checkboxWithTitle: "", target: nil, action: nil)
            check.state = (value as? Bool) == true ? .on : .off
            controls[name] = check
            row.addArrangedSubview(check)
        } else {
            let field = deckField(complex ? "JSON" : "", deckDefaultText(value))
            controls[name] = field
            row.addArrangedSubview(field)
        }
        stack.addArrangedSubview(row)
    }
    if !controls.isEmpty {
        let height = max(60, stack.fittingSize.height)
        stack.translatesAutoresizingMaskIntoConstraints = true
        stack.frame = NSRect(x: 0, y: 0, width: 376, height: height)
        scroll.frame = NSRect(x: 0, y: 0, width: 400, height: min(320, height + 4))
        scroll.documentView = stack
        stack.scroll(NSPoint(x: 0, y: stack.isFlipped ? 0 : max(0, height - 320)))
        alert.accessoryView = scroll
    }
    while true {
        guard present(alert) else { return nil }
        var output: [String: Any] = [:]
        var invalid: String?
        for name in names {
            let type = ((properties[name] as? [String: Any])?["type"] as? String) ?? "string"
            let control = controls[name]
            if let file = control as? FileButton {
                if file.urls.isEmpty {
                    if required.contains(name) { invalid = name }
                } else if let count = file.count {
                    if count.contains(file.urls.count) { output[name] = file.urls } else { invalid = name }
                } else { output[name] = file.urls[0] }
                continue
            }
            if let popup = control as? NSPopUpButton {
                output[name] = popup.selectedItem?.representedObject
                continue
            }
            if type == "boolean" {
                output[name] = (control as? NSButton)?.state == .on
                continue
            }
            let text = ((control as? NSTextField)?.stringValue ?? "").trimmingCharacters(in: .whitespaces)
            if text.isEmpty {
                if required.contains(name) { invalid = name }
                continue
            }
            switch type {
            case "integer":
                if let value = Int(text) { output[name] = value } else { invalid = name }
            case "number":
                if let value = Double(text), value.isFinite { output[name] = value } else { invalid = name }
            case "object", "array":
                if let data = text.data(using: .utf8), let json = try? JSONSerialization.jsonObject(with: data) { output[name] = json } else { invalid = name }
            default:
                output[name] = text
            }
            if invalid != nil { break }
        }
        if let bad = invalid {
            alert.messageText = L("deck.invalid", bad)
            alert.informativeText = summary
            continue
        }
        return output
    }
}
