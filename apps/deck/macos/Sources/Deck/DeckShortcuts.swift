import AppKit

@MainActor
private final class DeckTile: NSObject {
    let run: () -> Void
    init(_ run: @escaping () -> Void) { self.run = run; super.init() }
    @objc func fire(_ sender: NSButton) {
        // let menu tracking unwind first, then launch the action
        sender.enclosingMenuItem?.menu?.cancelTracking()
        onRunLoop(run)
    }
}

/// Keeps the target of its button.
private final class DeckTileBox: NSView { var tile: DeckTile? }

/// One deck tile: the symbol drawn over its title, centred in a rounded tile.
@MainActor
private final class DeckTileButton: NSButton {
    static let tileHeight: CGFloat = 60
    static let wideHeight: CGFloat = 34
    static let cornerRadius: CGFloat = 9

    private let stack = NSStackView()
    private let mark = NSImageView()
    private let wide: Bool   // the main button: one line in the palette's colour
    private var hovering = false
    private var hoverArea: NSTrackingArea?

    init(symbol: String, title: String, tint: NSColor, enabled: Bool,
         wide: Bool = false, tileTarget: AnyObject, tileAction: Selector) {
        self.wide = wide
        super.init(frame: .zero)
        setButtonType(.momentaryChange)
        isBordered = false
        self.title = ""
        imagePosition = .noImage
        wantsLayer = true
        stack.orientation = wide ? .horizontal : .vertical
        stack.alignment = wide ? .centerY : .centerX
        stack.spacing = wide ? 7 : 5
        stack.translatesAutoresizingMaskIntoConstraints = false
        stack.setAccessibilityElement(false)
        mark.image = DeckTileButton.ink(symbol)
        mark.imageScaling = .scaleProportionallyUpOrDown
        mark.contentTintColor = tint.withAlphaComponent(enabled ? 1 : 0.5)
        mark.setAccessibilityElement(false)
        let caption = NSTextField(labelWithString: title)
        caption.font = NSFont.systemFont(ofSize: wide ? 13 : 11, weight: wide ? .semibold : .medium)
        caption.textColor = NSColor.labelColor.withAlphaComponent(enabled ? 1 : 0.5)
        caption.alignment = .center
        caption.lineBreakMode = .byTruncatingTail
        caption.cell?.lineBreakMode = .byTruncatingTail
        caption.maximumNumberOfLines = 1
        caption.isEditable = false
        caption.isSelectable = false
        caption.setAccessibilityElement(false)
        stack.addArrangedSubview(mark)
        stack.addArrangedSubview(caption)
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.centerXAnchor.constraint(equalTo: centerXAnchor),
            stack.centerYAnchor.constraint(equalTo: centerYAnchor),
            stack.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 5),
            stack.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -5),
            stack.topAnchor.constraint(greaterThanOrEqualTo: topAnchor, constant: wide ? 5 : 11),
            stack.bottomAnchor.constraint(lessThanOrEqualTo: bottomAnchor, constant: wide ? -5 : -11)])
        target = tileTarget
        action = tileAction
        isEnabled = enabled
        setAccessibilityLabel(title)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    /// The symbol scaled to one ink height, so every tile shows a mark of the same size.
    private static func ink(_ symbol: String) -> NSImage? {
        let config = NSImage.SymbolConfiguration(pointSize: 14, weight: .medium)
        guard let base = NSImage(systemSymbolName: symbol, accessibilityDescription: symbol)?
            .withSymbolConfiguration(config), base.size.height > 0 else { return nil }
        let inkHeight: CGFloat = 19
        let scale = inkHeight / base.size.height
        let box = NSSize(width: ceil(base.size.width * scale), height: inkHeight)
        let out = NSImage(size: box)
        out.lockFocus()
        base.draw(in: NSRect(origin: .zero, size: box), from: .zero, operation: .sourceOver, fraction: 1)
        out.unlockFocus()
        out.isTemplate = true
        return out
    }

    /// The whole tile answers a click: symbol and caption alike.
    override func hitTest(_ point: NSPoint) -> NSView? {
        return super.hitTest(point) != nil ? self : nil
    }

    override var intrinsicContentSize: NSSize {
        var size = super.intrinsicContentSize
        size.height = wide ? Self.wideHeight : Self.tileHeight
        return size
    }

    override func draw(_ dirtyRect: NSRect) {
        let path = NSBezierPath(roundedRect: bounds,
                                xRadius: Self.cornerRadius, yRadius: Self.cornerRadius)
        if isEnabled, isHighlighted {
            NSColor.black.withAlphaComponent(0.13).setFill()
        } else {
            let alpha: CGFloat
            if !isEnabled { alpha = 0.03 }
            else if hovering { alpha = 0.11 }
            else { alpha = 0.065 }
            (wide && isEnabled ? Palette.current.deckColor : NSColor.labelColor).withAlphaComponent(wide && isEnabled ? alpha + 0.12 : alpha).setFill()
        }
        path.fill()
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let hoverArea { removeTrackingArea(hoverArea); self.hoverArea = nil }
        let area = NSTrackingArea(rect: .zero,
                                  options: [.mouseEnteredAndExited, .inVisibleRect, .activeAlways, .enabledDuringMouseDrag],
                                  owner: self, userInfo: nil)
        hoverArea = area
        addTrackingArea(area)
    }

    override func mouseEntered(with event: NSEvent) {
        hovering = true
        needsDisplay = true
    }

    override func mouseExited(with event: NSEvent) {
        hovering = false
        needsDisplay = true
    }

}

extension AppDelegate {
    @MainActor
    /// The chat model, always in the same place: start it with the preset it ran with last, then open the chat.
    func addChatButton() {
        chatItem = nil
        guard let (view, title) = chatButton() else { return }
        let item = NSMenuItem()
        item.view = view
        item.title = title
        menu.addItem(item)
        chatItem = item
    }

    /// In the open menu: the model has started or stopped meanwhile.
    func updateChatButton() {
        guard let chatItem, let (view, title) = chatButton(), title != chatItem.title else { return }
        chatItem.view = view
        chatItem.title = title
    }

    private func chatButton() -> (NSView, String)? {
        guard let s = state, let chat = s.chat else { return nil }
        let available = busy == nil && !s.queueRunning
        let client = self.client
        let preset = { (id: String?) in deckPresetTitle(chat.presetTitle(id) ?? chat.title) }
        let symbol: String, title: String, on: Bool, run: () -> Void
        if startingPreset != nil || chat.starting {
            (symbol, title, on, run) = ("hourglass", L("deck.chatStarting", preset(startingPreset ?? chat.preset)), false, {})
        } else if chat.running {
            (symbol, title, on) = ("bubble.left.and.bubble.right", L("menu.chat"), true)
            run = { [weak self] in guard let self, self.current(client) else { return }; self.openChat() }
        } else if s.canControl {
            (symbol, title, on) = ("play.fill", L("deck.chatStart", preset(lastPreset)), available)
            run = { [weak self] in guard let self, self.current(client) else { return }; self.startLastChat() }
        } else { return nil }
        let tile = DeckTile(run)
        let button = DeckTileButton(symbol: symbol, title: title, tint: Palette.current.deckColor, enabled: on, wide: true,
                                    tileTarget: tile, tileAction: #selector(DeckTile.fire(_:)))
        button.toolTip = chat.running ? L("deck.chatSSH") : title
        button.frame = NSRect(x: 12, y: 0, width: 344 - 24, height: DeckTileButton.wideHeight)
        let box = DeckTileBox(frame: NSRect(x: 0, y: 0, width: 344, height: DeckTileButton.wideHeight + 10))
        box.tile = tile
        box.addSubview(button)
        return (box, title)
    }

    @MainActor
    func addShortcuts(_ s: PCState, available: Bool) {
        let client = self.client
        var tiles: [(String, String, Bool, () -> Void)] = []
        if self.drawTool?.isEmpty == false {
            tiles.append(("wand.and.stars", L("deck.image"), available,
                          { [weak self] in guard let self, self.current(client) else { return }; self.drawPrompt() }))
        }
        if let images = s.images, s.canControl || images.on {
            let on = images.running || (s.canControl && available && !images.on)
            tiles.append(("paintbrush", images.title, on,
                          { [weak self] in guard let self, self.current(client) else { return }; self.openImages() }))
        }
        guard !tiles.isEmpty else { return }

        let pad: CGFloat = 12, gap: CGFloat = 6, height = DeckTileButton.tileHeight
        var keep: [DeckTile] = []
        let views: [DeckTileButton] = tiles.map { symbol, title, on, run in
            let t = DeckTile(run); keep.append(t)
            let b = DeckTileButton(symbol: symbol, title: title,
                                   tint: Palette.current.deckColor, enabled: on,
                                   tileTarget: t, tileAction: #selector(DeckTile.fire(_:)))
            b.heightAnchor.constraint(equalToConstant: height).isActive = true
            return b
        }
        let row = NSStackView(views: views)
        row.orientation = .horizontal
        row.distribution = .fillEqually
        row.spacing = gap
        row.translatesAutoresizingMaskIntoConstraints = false
        let box = NSView(frame: NSRect(x: 0, y: 0, width: 344, height: height + pad * 2))
        box.addSubview(row)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: pad),
            row.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -pad),
            row.topAnchor.constraint(equalTo: box.topAnchor, constant: pad),
            row.bottomAnchor.constraint(equalTo: box.bottomAnchor, constant: -pad)])
        let item = NSMenuItem()
        item.view = box
        item.representedObject = keep
        item.isEnabled = true
        menu.addItem(item)
    }
}
