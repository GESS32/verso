import AppKit

// MARK: - deck wording

/// The title of a preset without its leading emoji.
func deckPresetTitle(_ title: String) -> String {
    var chars = Array(title)
    while let first = chars.first, first.isWhitespace || isEmojiPresentation(first) { chars.removeFirst() }
    let s = String(chars)
    return s.isEmpty ? title : s
}

/// One grapheme that is a picture and not a word: an emoji in its coloured form.
private func isEmojiPresentation(_ c: Character) -> Bool {
    return c.unicodeScalars.contains { $0.properties.isEmojiPresentation || $0.value == 0xFE0F }
}

extension Palette {
    /// The palette's colour as the deck shows it: darker in the light appearance, where it has to be read.
    var deckColor: NSColor {
        let dark = NSApp.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
        switch self {
        case .emberRed:
            return dark ? NSColor(srgbRed: 1.00, green: 0.51, blue: 0.47, alpha: 1)
                        : NSColor(srgbRed: 0.72, green: 0.23, blue: 0.18, alpha: 1)
        case .graphiteSilver:
            return dark ? NSColor(srgbRed: 0.84, green: 0.87, blue: 0.92, alpha: 1)
                        : NSColor(srgbRed: 0.31, green: 0.36, blue: 0.42, alpha: 1)
        }
    }
}

extension NSColor {
    /// The secondary ink of the deck: the wording and the disclosure, a shade above the system grey.
    static var deckSecondary: NSColor { .labelColor.withAlphaComponent(0.75) }
}

// MARK: - header

/// The station header of the menu: who it is, what runs on it and what that costs.
final class DeckHeader: NSView {
    nonisolated static let width: CGFloat = 344

    private let inset: CGFloat = 14
    private let name: String
    private var address: String?
    private let onEngine: ((Station.Engine) -> Void)?
    /// What was drawn last, so the folded load can be opened at once.
    private var drawn: (station: Station, stats: PCStats?)?
    /// The engines whose row is a button, in the order they were drawn.
    private var tappable: [Station.Engine] = []
    private var expanded = UserDefaults.standard.bool(forKey: "deckExpanded")
    private var y: CGFloat = 10

    init(name: String, station: Station, stats: PCStats?, address: String? = nil,
         onEngine: ((Station.Engine) -> Void)? = nil) {
        self.name = name
        self.address = address
        self.onEngine = onEngine
        super.init(frame: NSRect(x: 0, y: 0, width: DeckHeader.width, height: 10))
        wantsLayer = true
        render(station: station, stats: stats)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override var isFlipped: Bool { true }

    private var row: CGFloat { Self.width - inset * 2 }

    /// Draws the whole header again: the view grows to what it has to show.
    func render(station: Station, stats: PCStats?) {
        drawn = (station, stats)
        tappable = []
        subviews.forEach { $0.removeFromSuperview() }
        y = 10
        let accent = Palette.current.deckColor
        let titleFont = font(13, .semibold)
        let subFont = font(11, .regular)
        let engineFont = font(14, .semibold)

        // the mark, the name, and the fact that the station answers
        let mark = NSImageView(image: NSImage(systemSymbolName: "chevron.down", accessibilityDescription: nil) ?? NSImage())
        mark.contentTintColor = accent
        mark.setAccessibilityElement(false)
        mark.frame = NSRect(x: inset, y: y + 4, width: 12, height: 12)
        addSubview(mark)
        let online = L("deck.online")
        let onlineWidth = size(online, subFont)
        let dot: CGFloat = 7
        let title = label(name, titleFont, .labelColor)
        title.frame = NSRect(x: inset + 18, y: y, width: row - 18 - onlineWidth - dot - 10, height: height(titleFont))
        title.setAccessibilityLabel(name)
        addSubview(title)
        put(online, subFont, .deckSecondary, x: inset + row - onlineWidth - dot - 6, width: onlineWidth)
        let dotView = NSView()
        dotView.wantsLayer = true
        dotView.layer?.cornerRadius = dot / 2
        dotView.layer?.backgroundColor = NSColor.systemGreen.cgColor
        dotView.setAccessibilityLabel(online)
        dotView.frame = NSRect(x: inset + row - dot, y: y + 5, width: dot, height: dot)
        addSubview(dotView)
        y += height(titleFont) + 3

        // the address that answered and the mode that is on
        let mode = station.actions.first { $0.group == "mode" && $0.active == true }.map { $0.title }
        let sub = [Self.host(address), mode].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " \u{00b7} ")
        if !sub.isEmpty {
            let s = label(sub, subFont, .deckSecondary)
            s.frame = NSRect(x: inset, y: y, width: row, height: height(subFont))
            addSubview(s)
            y += height(subFont) + 6
        }

        // the engines that are up; a running one also answers how fast
        for engine in station.engines where engine.on {
            let canStart = onEngine != nil && !engine.presets.isEmpty
            let text = deckPresetTitle(engine.presetTitle(engine.preset) ?? engine.title)
            put(text, engineFont, .labelColor, width: row - (canStart ? 22 : 0))
            if canStart {
                let chevron = NSButton()
                chevron.isBordered = false
                chevron.title = ""
                chevron.imagePosition = .imageTrailing
                chevron.alignment = .right
                chevron.image = NSImage(systemSymbolName: "chevron.right", accessibilityDescription: nil)
                chevron.contentTintColor = .deckSecondary
                chevron.toolTip = text
                chevron.setAccessibilityLabel(text)
                chevron.tag = tappable.count
                chevron.target = self
                chevron.action = #selector(engineTapped(_:))
                chevron.frame = NSRect(x: inset, y: y - 2, width: row, height: height(engineFont) + 4)
                addSubview(chevron)
                tappable.append(engine)
            }
            y += height(engineFont) + 2
            if engine.starting {
                put(L("deck.starting"), subFont, .deckSecondary, width: row)
                y += height(subFont) + 4
            } else if engine.running, let speed = engine.speed {
                put(L("deck.reply"), subFont, .deckSecondary, width: row - 90)
                let rate = L("deck.rate", speed.tokens_per_second)
                let rateWidth = size(rate, subFont)
                put(rate, subFont, accent, x: inset + row - rateWidth, width: rateWidth)
                y += height(subFont) + 4
            }
        }

        // the load, folded until it is opened; only where there is a load to show
        if stats != nil {
            let open = NSButton()
            open.isBordered = false
            open.title = L("deck.load")
            open.font = subFont
            open.imagePosition = .imageTrailing
            open.image = NSImage(systemSymbolName: expanded ? "chevron.down" : "chevron.right", accessibilityDescription: nil)
            open.contentTintColor = .deckSecondary
            open.toolTip = L("deck.load")
            open.setAccessibilityLabel(L("deck.load"))
            open.target = self
            open.action = #selector(toggleLoad)
            open.frame = NSRect(x: inset - 3, y: y - 2, width: size(open.title, subFont) + 24, height: height(subFont) + 4)
            addSubview(open)
            y += height(subFont) + 8
        }

        if expanded, let stats {
            let absent = stats.absent
            if !absent.contains("gpu_busy") || !absent.contains("gpu_temp") || !absent.contains("gpu_w") {
                addLoad("GPU",
                        absent.contains("gpu_busy") ? nil : stats.gpu,
                        absent.contains("gpu_temp") ? nil : stats.gpuTemp,
                        absent.contains("gpu_w") ? nil : stats.gpuPower, accent)
            }
            if !absent.contains("cpu") || !absent.contains("cpu_temp") || stats.cpuPower != nil {
                addLoad("CPU",
                        absent.contains("cpu") ? nil : stats.cpu,
                        absent.contains("cpu_temp") ? nil : stats.cpuTemp,
                        stats.cpuPower, accent)
            }
            y += 2
        }

        // the memory: always, as far as the station reports it
        if let stats {
            if !stats.absent.contains("vram"), stats.vramTotal > 0 {
                addBar("VRAM", stats.vramUsed, stats.vramTotal, accent)
            }
            if !stats.absent.contains("ram"), stats.memTotal > 0 {
                addBar("RAM", stats.memUsed, stats.memTotal, .secondaryLabelColor)
            }
        }

        frame = NSRect(x: frame.minX, y: frame.minY, width: Self.width, height: y + 8)
    }

    // MARK: rows

    private func addLoad(_ which: String, _ load: Int?, _ temp: Int?, _ power: Int?, _ accent: NSColor) {
        let f = font(11, .regular)
        put(which, f, .deckSecondary, width: 40)
        if let load {
            put("\(load)%", f, .labelColor, right: inset + 118, width: 56)
        }
        if let temp {
            put("\(temp)\u{00b0}C", f, .labelColor, right: inset + 196, width: 56)
        }
        if let power {
            put("\(power) \(L("deck.watt"))", f, accent, right: inset + row, width: 96)
        }
        y += height(f) + 2
    }

    private func addBar(_ which: String, _ used: Double, _ total: Double, _ tint: NSColor) {
        let f = font(11, .regular)
        let number = NumberFormatter()
        number.numberStyle = .decimal
        number.minimumFractionDigits = 1
        number.maximumFractionDigits = 1
        let usedText = number.string(from: NSNumber(value: used)) ?? String(format: "%.1f", used)
        let totalText = number.string(from: NSNumber(value: total)) ?? String(format: "%.1f", total)
        let amount = "\(usedText) / \(totalText) \(L("deck.gb"))"
        let labelWidth: CGFloat = 38
        let trackWidth: CGFloat = 155
        let trackX = inset + labelWidth + 6
        put(which, f, .deckSecondary, width: labelWidth)
        let track = NSView()
        track.wantsLayer = true
        track.layer?.cornerRadius = 2
        track.layer?.backgroundColor = NSColor.separatorColor.cgColor
        track.setAccessibilityLabel("\(which) \(amount)")
        track.frame = NSRect(x: trackX, y: y + 3, width: trackWidth, height: 4)
        addSubview(track)
        let fill = NSView()
        fill.wantsLayer = true
        fill.layer?.cornerRadius = 2
        fill.layer?.backgroundColor = tint.cgColor
        let share = total > 0 ? CGFloat(min(1, max(0, used / total))) : 0
        fill.frame = NSRect(x: trackX, y: y + 3, width: trackWidth * share, height: 4)
        addSubview(fill)
        put(amount, f, .deckSecondary, right: inset + row, width: 110)
        y += height(f) + 4
    }

    // MARK: clicks

    @objc private func toggleLoad() {
        expanded.toggle()
        UserDefaults.standard.set(expanded, forKey: "deckExpanded")
        if let drawn {
            render(station: drawn.station, stats: drawn.stats)
        }
    }

    @objc private func engineTapped(_ sender: NSButton) {
        guard let onEngine, tappable.indices.contains(sender.tag) else { return }
        onEngine(tappable[sender.tag])
    }

    // MARK: drawing helpers

    /// Places one line of text: at `x`, or with its right edge at `right`.
    private func put(_ text: String, _ f: NSFont, _ color: NSColor, x: CGFloat? = nil,
                     right: CGFloat? = nil, width: CGFloat) {
        let label = NSTextField(labelWithString: text)
        label.font = f
        label.textColor = color
        label.alignment = right == nil ? .left : .right
        label.lineBreakMode = .byTruncatingTail
        label.isEditable = false
        label.isSelectable = false
        label.isBezeled = false
        label.drawsBackground = false
        let origin = x ?? (right.map { $0 - width } ?? inset)
        label.frame = NSRect(x: origin, y: y, width: width, height: height(f))
        addSubview(label)
    }

    private func label(_ text: String, _ f: NSFont, _ color: NSColor) -> NSTextField {
        let t = NSTextField(labelWithString: text)
        t.font = f
        t.textColor = color
        t.lineBreakMode = .byTruncatingTail
        t.isEditable = false
        t.isSelectable = false
        t.isBezeled = false
        t.drawsBackground = false
        return t
    }

    private func font(_ size: CGFloat, _ weight: NSFont.Weight) -> NSFont {
        return NSFont.monospacedDigitSystemFont(ofSize: size, weight: weight)
    }

    private func height(_ f: NSFont) -> CGFloat { ceil(f.ascender - f.descender) + 2 }

    private func size(_ text: String, _ f: NSFont) -> CGFloat {
        ceil((text as NSString).size(withAttributes: [.font: f]).width) + 5
    }

    /// The host of an address, without its scheme.
    private static func host(_ address: String?) -> String? {
        guard let address, !address.isEmpty else { return nil }
        let full = address.contains("://") ? address : "http://" + address
        return URL(string: full)?.host ?? address
    }
}
