// A local macOS companion for the Codex MCP status line. Its only input is stdin.
import AppKit

struct Row: Decodable, Equatable {
    let title: String
    let values: [String]
    let color: String?
    let meter: Double?
}

private func color(_ hex: String?, fallback: NSColor = .secondaryLabelColor) -> NSColor {
    guard let hex, hex.count == 7, hex.first == "#", let n = UInt32(hex.dropFirst(), radix: 16) else { return fallback }
    return NSColor(srgbRed: CGFloat(n >> 16) / 255, green: CGFloat(n >> 8 & 255) / 255,
                   blue: CGFloat(n & 255) / 255, alpha: 1)
}

private let symbols = [
    "Model":"cpu", "Project":"folder", "Git":"arrow.triangle.branch", "Context":"circle.dashed",
    "Tokens":"arrow.up.arrow.down", "Cache":"cylinder", "5h":"timer", "Weekly":"calendar",
    "Session":"bubble.left", "Thread":"number", "Account":"person", "Access":"lock",
    "Review":"checkmark.shield", "Time":"clock", "Turns":"arrow.triangle.2.circlepath",
    "Tools":"wrench.and.screwdriver", "Agents":"person.2", "MCP":"powerplug", "Skills":"sparkles",
    "Tasks":"checklist", "Cost":"creditcard"
]

final class Dashboard: NSView {
    override var isFlipped: Bool { true }
    private var rows = [Row]()
    private var labels = [NSTextField]()
    private var icons = [NSImageView]()
    private var fields = [NSTextField]()
    private var tracks = [NSView]()
    private var fills = [NSView]()
    private var dividers = [NSBox]()

    func update(_ incoming: [Row], width: CGFloat) {
        if rows == incoming && width == bounds.width { return }
        if incoming.map({$0.title}) != rows.map({$0.title}) {
            subviews.forEach { $0.removeFromSuperview() }
            labels = []; icons = []; fields = []; tracks = []; fills = []; dividers = []
            for row in incoming {
                let header = NSTextField(labelWithString: row.title)
                header.font = .systemFont(ofSize: 12, weight: .semibold)
                let icon = NSImageView()
                icon.image = NSImage(systemSymbolName: symbols[row.title] ?? "info.circle", accessibilityDescription: nil)
                let value = NSTextField(wrappingLabelWithString: "")
                value.font = .monospacedSystemFont(ofSize: 12, weight: .regular)
                value.isSelectable = true
                value.maximumNumberOfLines = 0
                value.lineBreakMode = .byCharWrapping
                let track = NSView(), fill = NSView()
                for bar in [track, fill] {
                    bar.wantsLayer = true
                    bar.layer?.cornerRadius = 2.5
                }
                track.layer?.backgroundColor = NSColor.white.withAlphaComponent(0.12).cgColor
                track.addSubview(fill)
                let rule = NSBox()
                rule.boxType = .separator
                for view in [header, icon, value, track, rule] as [NSView] { addSubview(view) }
                labels.append(header); icons.append(icon); fields.append(value)
                tracks.append(track); fills.append(fill); dividers.append(rule)
            }
        }
        rows = incoming
        for (i, row) in rows.enumerated() {
            let accent = color(row.color, fallback: .systemTeal)
            labels[i].textColor = accent
            icons[i].contentTintColor = accent
            let contents = row.values.joined(separator: "  ·  ")
            if fields[i].stringValue != contents { fields[i].stringValue = contents }
            fields[i].textColor = contents == "—" ? .tertiaryLabelColor : .labelColor
            fills[i].layer?.backgroundColor = accent.cgColor
        }
        arrange(width: width)
    }

    func arrange(width: CGFloat) {
        let column = max(130, width - 126)
        var y: CGFloat = 8
        for (i, row) in rows.enumerated() {
            let group = ["Context", "5h", "Session", "Time", "Tools"].contains(row.title)
            dividers[i].isHidden = !group
            if group {
                dividers[i].frame = NSRect(x: 15, y: y + 3, width: width - 30, height: 1)
                y += 8
            }
            let h = max(16, ceil(fields[i].cell?.cellSize(forBounds:
                NSRect(x: 0, y: 0, width: column, height: 5000)).height ?? 16))
            icons[i].frame = NSRect(x: 16, y: y + 6, width: 16, height: 16)
            labels[i].frame = NSRect(x: 39, y: y + 6, width: 67, height: 18)
            fields[i].frame = NSRect(x: 107, y: y + 6, width: column, height: h)
            y += h + 11
            tracks[i].isHidden = row.meter == nil
            if let meter = row.meter {
                tracks[i].frame = NSRect(x: 109, y: y - 1, width: column - 4, height: 5)
                fills[i].frame = NSRect(x: 0, y: 0, width: (column - 4) * min(1, max(0, meter / 100)), height: 5)
                y += 9
            }
        }
        setFrameSize(NSSize(width: width, height: y + 9))
    }
}

final class Companion: NSObject, NSWindowDelegate {
    let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 675, height: 660),
        styleMask: [.titled, .closable, .miniaturizable, .resizable, .nonactivatingPanel],
        backing: .buffered, defer: false)
    let scroll = NSScrollView()
    let dashboard = Dashboard()
    let status = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    var first = true
    var latest = Date()
    var paused = false
    var hiddenByUser = false

    func start() {
        panel.title = "Codex HUD"
        panel.isReleasedWhenClosed = false
        panel.hidesOnDeactivate = false
        panel.isFloatingPanel = false
        panel.level = .normal
        panel.appearance = NSAppearance(named: .darkAqua)
        panel.backgroundColor = color("#11252D")
        panel.minSize = NSSize(width: 360, height: 240)
        panel.isRestorable = false
        panel.collectionBehavior = [.fullScreenAuxiliary, .moveToActiveSpace]
        scroll.frame = panel.contentView?.bounds ?? panel.contentRect(forFrameRect: panel.frame)
        scroll.autoresizingMask = [.width, .height]
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.documentView = dashboard
        panel.contentView = scroll
        if let frame = NSScreen.main?.visibleFrame {
            let w = min(724, frame.width - 36), h = min(790, frame.height - 44)
            panel.setFrame(NSRect(x:frame.maxX - w - 18, y:frame.maxY - h - 18, width:w, height:h), display:false)
        }
        panel.setFrameAutosaveName("CodexHUDWindow")
        panel.delegate = self
        status.button?.image = NSImage(systemSymbolName: "terminal", accessibilityDescription: "Codex HUD")
        status.button?.toolTip = "Codex HUD"
        status.button?.target = self
        status.button?.action = #selector(toggle)
        Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { [weak self] _ in
            guard let self, Date().timeIntervalSince(self.latest) > 15 else { return }
            self.panel.title = "Codex HUD  ·  Paused"
            self.paused = true
        }
    }
    func windowDidResize(_ notification: Notification) {
        dashboard.arrange(width: scroll.contentSize.width)
    }
    func windowShouldClose(_ sender: NSWindow) -> Bool {
        panel.orderOut(nil)
        hiddenByUser = true
        return false
    }
    @objc func toggle() {
        if panel.isVisible && !panel.isMiniaturized && panel.occlusionState.contains(.visible) {
            panel.orderOut(nil); hiddenByUser = true
        } else {
            panel.deminiaturize(nil); panel.orderFrontRegardless(); hiddenByUser = false
        }
    }
    func accept(_ rows: [Row]) {
        latest = Date()
        panel.title = "Codex HUD"
        dashboard.update(rows, width: scroll.contentSize.width)
        if first || (paused && !hiddenByUser && !panel.isVisible) { panel.orderFrontRegardless() }
        if CommandLine.arguments.contains("--check") {
            print("Codex HUD visible=\(panel.isVisible) rows=\(rows.count) height=\(dashboard.frame.height) width=\(dashboard.frame.width)")
            fflush(stdout)
        }
        first = false; paused = false
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let companion = Companion()
companion.start()
DispatchQueue.global(qos: .userInitiated).async {
    let decoder = JSONDecoder()
    while let line = readLine() {
        guard line.utf8.count <= 65536, let rows = try? decoder.decode([Row].self, from: Data(line.utf8)),
              !rows.isEmpty && rows.count <= 64 else { continue }
        DispatchQueue.main.async { companion.accept(rows) }
    }
    DispatchQueue.main.async { NSApp.terminate(nil) }
}
app.run()
