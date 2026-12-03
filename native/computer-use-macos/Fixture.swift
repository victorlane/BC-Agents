// A disposable target for real computer-use acceptance; it has no external effects.
import AppKit

@MainActor
final class Fixture: NSObject, NSApplicationDelegate {
    var window: NSWindow!
    let countLabel = NSTextField(labelWithString: "Clicks: 0")
    var count = 0
    var otherWindow: NSWindow?
    var resultWindow: NSWindow?
    let delayedButton = NSButton(title: "Finish Later", target: nil, action: nil)
    let observationMode = ProcessInfo.processInfo.environment["BCA_FIXTURE_OBSERVATION"] == "1"
    let windowControlsMode = ProcessInfo.processInfo.environment["BCA_FIXTURE_WINDOW_CONTROLS"] == "1"
    let visibility = ProcessInfo.processInfo.environment["BCA_FIXTURE_VISIBILITY"]
    let counterPath = ProcessInfo.processInfo.environment["BCA_FIXTURE_COUNTER_PATH"]

    func applicationDidFinishLaunching(_ notification: Notification) {
        window = NSWindow(contentRect: NSRect(x: 80, y: 120, width: 460, height: 240),
                          styleMask: [.titled, .closable, .miniaturizable], backing: .buffered, defer: false)
        window.title = "BC Agents Computer Use Test Window"
        let button = NSButton(title: "Increment", target: self, action: #selector(increment))
        button.frame = NSRect(x: 24, y: 155, width: 120, height: 32)
        countLabel.frame = NSRect(x: 170, y: 160, width: 220, height: 24)
        let field = NSTextField(string: "Initial text")
        field.setAccessibilityLabel("Test field")
        field.frame = NSRect(x: 24, y: 90, width: 380, height: 28)
        let note = NSTextField(labelWithString: "Test window only; reads and changes no other files.")
        note.frame = NSRect(x: 24, y: 32, width: 410, height: 24)
        for view in [button, countLabel, field, note] { window.contentView!.addSubview(view) }
        if ProcessInfo.processInfo.environment["BCA_FIXTURE_INDEXED_TEXT"] == "1" {
            let target = NSTextField(string: "Target initial")
            target.setAccessibilityLabel("Target field")
            target.frame = NSRect(x: 24, y: 120, width: 380, height: 28)
            window.contentView!.addSubview(target)
            window.makeFirstResponder(field)
        }
        if ProcessInfo.processInfo.environment["BCA_FIXTURE_PASTE"] == "1" {
            // A focused control without a settable value, so paste-text has to use the clipboard.
            let target = PasteTarget(at: NSRect(x: 170, y: 120, width: 230, height: 28))
            window.contentView!.addSubview(target)
            window.makeFirstResponder(target)
        }
        if observationMode {
            let close = NSButton(title: "Close Test Windows", target: self, action: #selector(closeTestWindows))
            close.frame = NSRect(x: 24, y: 58, width: 140, height: 28)
            window.contentView!.addSubview(close)
            delayedButton.target = self
            delayedButton.action = #selector(completeLater)
            delayedButton.frame = NSRect(x: 200, y: 58, width: 120, height: 28)
            delayedButton.isEnabled = !windowControlsMode
            window.contentView!.addSubview(delayedButton)
            if windowControlsMode {
                let open = NSButton(title: "Open Result", target: self, action: #selector(openResult))
                open.frame = NSRect(x: 24, y: 190, width: 120, height: 32)
                window.contentView!.addSubview(open)
            }
            let other = NSWindow(contentRect: NSRect(x: 600, y: 120, width: windowControlsMode ? 400 : 460, height: 240),
                                 styleMask: [.titled, .closable], backing: .buffered, defer: false)
            other.title = "BC Agents Computer Use Other Test Window"
            other.isReleasedWhenClosed = false
            let label = NSTextField(labelWithString: "Another window; it gets no results from the main window.")
            label.frame = NSRect(x: 24, y: 120, width: 400, height: 28)
            other.contentView!.addSubview(label)
            otherWindow = other
            other.orderBack(nil)
            window.isReleasedWhenClosed = false
            window.orderFront(nil)
            recordCount()
        } else {
            window.orderBack(nil)
        }
        if let visibility {
            DispatchQueue.main.async {
                if visibility == "minimized" {
                    self.window.miniaturize(nil)
                } else if visibility == "app_hidden" {
                    NSApp.hide(nil)
                }
                self.recordCount()
            }
        }
    }

    @objc func increment() {
        count += 1
        countLabel.stringValue = "Clicks: \(count)"
        if observationMode {
            recordCount()
            // The inventory sorts by size. Resize to make the index change
            // independent of WindowServer's ordering of background windows.
            if windowControlsMode { otherWindow?.setContentSize(NSSize(width: 540, height: 240)) }
            otherWindow?.orderFront(nil)
        }
    }

    @objc func completeLater() {
        countLabel.stringValue = "Processing"
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self] in
            self?.countLabel.stringValue = "Async work done"
        }
    }

    @objc func closeTestWindows() {
        count += 1
        recordCount()
        otherWindow?.close()
        window.close()
    }

    @objc func openResult() {
        count += 1
        recordCount()
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.4) { [weak self] in
            guard let self else { return }
            delayedButton.isEnabled = true
            let result = NSWindow(contentRect: NSRect(x: 600, y: 380, width: 460, height: 240),
                                  styleMask: [.titled, .closable], backing: .buffered, defer: false)
            result.title = "BC Agents Computer Use Other Test Window"
            result.orderBack(nil)
            resultWindow = result
        }
    }

    private func recordCount() {
        guard let counterPath else { return }
        do {
            try String(count).write(toFile: counterPath, atomically: true, encoding: .utf8)
        } catch {
            NSLog("Fixture counter write failed: %@", String(describing: error))
        }
    }
}

/// A focused view without a settable value, so paste-text has to use the clipboard; takes Cmd+V without a menu bar.
@MainActor
final class PasteTarget: NSView {
    var pasted = ""
    convenience init(at frame: NSRect) {
        self.init(frame: frame)
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
        setAccessibilityLabel("Paste target")
    }
    override var acceptsFirstResponder: Bool { true }
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard event.modifierFlags.contains(.command), event.charactersIgnoringModifiers == "v" else {
            return super.performKeyEquivalent(with: event)
        }
        pasted = NSPasteboard.general.string(forType: .string) ?? ""
        setAccessibilityLabel("Pasted: " + pasted)
        return true
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let delegate = Fixture()
app.delegate = delegate
app.run()
