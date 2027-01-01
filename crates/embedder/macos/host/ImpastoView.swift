import AppKit
import Metal
import QuartzCore

/// Embeddable AppKit `NSView` rendering one `ImpastoSurface` via `CAMetalLayer`.
@MainActor
public final class ImpastoView: NSView, @MainActor NSTextInputClient {
    public let surface: ImpastoSurface
    private let metalLayer = CAMetalLayer()
    private var trackingArea: NSTrackingArea?
    private var wantsIme = false
    private var dragRegions: [ImpastoDragRegion]?
    private var defaultTitlebarRect: CGRect = .zero
    private var primaryMouseConsumed = false

    public init(surface: ImpastoSurface, frame: NSRect = .zero) {
        self.surface = surface
        super.init(frame: frame)
        wantsLayer = true
        metalLayer.device = MTLCreateSystemDefaultDevice()
        metalLayer.pixelFormat = .bgra8Unorm
        metalLayer.framebufferOnly = false
        layer = metalLayer
    }

    @available(*, unavailable)
    public required init?(coder: NSCoder) {
        nil
    }

    public override var isFlipped: Bool { true }
    public override var acceptsFirstResponder: Bool { window != nil }

    public override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        guard let event else { return false }
        return isInDragRegion(event)
    }

    public override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let win = window {
            let scale = win.backingScaleFactor > 0 ? win.backingScaleFactor : 2.0
            syncLayer(scale: scale)
            surface.attachedView = self
            surface.attach(to: self, layer: metalLayer, scale: scale)
            surface.attachAccessibilityView(self)
            surface.window?.syncWindowState()
            updateSurfaceBounds()
        } else {
            surface.detachAccessibilityView()
            if surface.attachedView === self {
                surface.attachedView = nil
            }
            surface.detachLayer()
        }
    }

    public override func layout() {
        super.layout()
        guard let win = window else { return }
        let scale = win.backingScaleFactor > 0 ? win.backingScaleFactor : 2.0
        syncLayer(scale: scale)
        updateSurfaceBounds()
    }

    public override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        guard let win = window else { return }
        let scale = win.backingScaleFactor > 0 ? win.backingScaleFactor : 2.0
        syncLayer(scale: scale)
        updateSurfaceBounds()
    }

    public override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea {
            removeTrackingArea(trackingArea)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseEnteredAndExited, .mouseMoved, .activeInKeyWindow, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingArea = area
    }

    func applyDragRegions(_ regions: [ImpastoDragRegion]) {
        dragRegions = regions
    }

    func setDefaultTitlebarRect(_ rect: CGRect) {
        defaultTitlebarRect = rect
    }

    func applyImeUpdate(json: String) {
        struct WireIme: Decodable {
            let shown: Bool
        }
        guard let decoded = try? JSONDecoder().decode(WireIme.self, from: Data(json.utf8)) else {
            return
        }
        if decoded.shown {
            wantsIme = true
            window?.makeFirstResponder(self)
            inputContext?.invalidateCharacterCoordinates()
        } else {
            wantsIme = false
            inputContext?.discardMarkedText()
        }
    }

    // ---- Accessibility ----

    public override func isAccessibilityElement() -> Bool { false }

    public override func accessibilityChildren() -> [Any]? {
        surface.accessibilityChildren()
    }

    public override func accessibilityHitTest(_ point: NSPoint) -> Any? {
        surface.accessibilityQueried()
        return super.accessibilityHitTest(point)
    }

    // ---- Edit Menu Actions ----

    @objc public func copy(_ sender: Any?) {
        surface.sendEditAction(0)
    }

    @objc public func cut(_ sender: Any?) {
        surface.sendEditAction(1)
    }

    @objc public func paste(_ sender: Any?) {
        surface.sendEditAction(2)
    }

    public override func selectAll(_ sender: Any?) {
        surface.sendEditAction(3)
    }

    // ---- Keyboard & NSTextInputClient ----

    public override func keyDown(with event: NSEvent) {
        let mods = modifierBits(event.modifierFlags)
        let chord = (mods & (2 | 4 | 8)) != 0
        if chord, let ch = shortcutCharacter(event) {
            surface.sendKeyDown(String(ch), modifiers: mods, shift: (mods & 1) != 0)
            return
        }
        interpretKeyEvents([event])
    }

    public override func keyUp(with event: NSEvent) {
        if let ch = shortcutCharacter(event) {
            let mods = modifierBits(event.modifierFlags)
            surface.sendKeyUp(String(ch), modifiers: mods, shift: (mods & 1) != 0)
        }
    }

    public override func flagsChanged(with event: NSEvent) {
        surface.sendFlagsChanged(modifiers: modifierBits(event.modifierFlags))
    }

    public func insertText(_ string: Any, replacementRange: NSRange) {
        guard let text = objectString(string) else { return }
        surface.imeInsert(text)
    }

    public override func doCommand(by selector: Selector) {
        _ = surface.performCommand(selector: selector)
    }

    public func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        guard let text = objectString(string) else { return }
        surface.imeSetMarked(text)
    }

    public func unmarkText() {
        surface.imeUnmark()
    }

    public func selectedRange() -> NSRange {
        surface.imeRanges().selection
    }

    public func markedRange() -> NSRange {
        surface.imeRanges().marked ?? NSRange(location: NSNotFound, length: 0)
    }

    public func hasMarkedText() -> Bool {
        surface.imeRanges().marked != nil
    }

    public func attributedSubstring(
        forProposedRange range: NSRange,
        actualRange: NSRangePointer?
    ) -> NSAttributedString? {
        nil
    }

    public func validAttributesForMarkedText() -> [NSAttributedString.Key] {
        []
    }

    public func firstRect(
        forCharacterRange range: NSRange,
        actualRange: NSRangePointer?
    ) -> NSRect {
        if let actualRange {
            let sel = surface.imeRanges().selection
            actualRange.pointee = NSRange(location: sel.location + sel.length, length: 0)
        }
        let localRect = surface.imeCaretRect() ?? bounds
        let inWindow = convert(localRect, to: nil)
        return window?.convertToScreen(inWindow) ?? inWindow
    }

    public func characterIndex(for point: NSPoint) -> Int {
        NSNotFound
    }

    // ---- Pointer, Scroll, Magnify, Drag Regions ----

    private func syncLayer(scale: CGFloat) {
        metalLayer.contentsScale = scale
        metalLayer.frame = bounds
        metalLayer.drawableSize = CGSize(
            width: max(1, (bounds.width * scale).rounded()),
            height: max(1, (bounds.height * scale).rounded())
        )
    }

    private func updateSurfaceBounds() {
        guard let win = window else { return }
        let scale = win.backingScaleFactor > 0 ? win.backingScaleFactor : 2.0
        let frameInWindow = convert(bounds, to: nil)
        surface.updateBounds(frameInWindow, scale: scale)
    }

    private func isInDragRegion(_ event: NSEvent) -> Bool {
        if window?.styleMask.contains(.fullScreen) == true { return false }
        let pt = convert(event.locationInWindow, from: nil)
        guard let regions = dragRegions else {
            return defaultTitlebarRect.contains(pt)
        }
        for region in regions.reversed() {
            if region.bounds.contains(pt) {
                return region.isDrag
            }
        }
        return false
    }

    private func performTitlebarDoubleClick(window: NSWindow) {
        let pref = UserDefaults.standard.string(forKey: "AppleActionOnDoubleClick")
        switch pref {
        case "Minimize":
            window.miniaturize(nil)
        case "None":
            break
        case "Fill":
            if let screen = window.screen {
                window.setFrame(screen.visibleFrame, display: true, animate: true)
            } else {
                window.zoom(nil)
            }
        default:
            window.zoom(nil)
        }
    }

    private func dispatchMouse(_ event: NSEvent, phase: UInt32, button: UInt32) {
        let pt = convert(event.locationInWindow, from: nil)
        surface.sendPointer(
            phase: phase,
            x: Float(pt.x),
            y: Float(pt.y),
            timeMs: event.timestamp * 1_000.0,
            button: button,
            buttons: UInt32(NSEvent.pressedMouseButtons & 0b111),
            modifiers: modifierBits(event.modifierFlags)
        )
    }

    public override func mouseDown(with event: NSEvent) {
        primaryMouseConsumed = false
        if let win = window, isInDragRegion(event) {
            primaryMouseConsumed = true
            if event.clickCount == 2 {
                performTitlebarDoubleClick(window: win)
            } else {
                win.performDrag(with: event)
            }
            return
        }
        window?.makeFirstResponder(self)
        surface.requestFocus()
        dispatchMouse(event, phase: 0, button: 1)
    }

    public override func mouseDragged(with event: NSEvent) {
        if primaryMouseConsumed { return }
        dispatchMouse(event, phase: 1, button: 1)
    }

    public override func mouseUp(with event: NSEvent) {
        if primaryMouseConsumed {
            primaryMouseConsumed = false
            return
        }
        dispatchMouse(event, phase: 2, button: 1)
    }

    public override func mouseMoved(with event: NSEvent) {
        dispatchMouse(event, phase: 1, button: 0)
    }

    public override func mouseExited(with event: NSEvent) {
        if NSEvent.pressedMouseButtons == 0 {
            NSCursor.arrow.set()
        }
        let pt = convert(event.locationInWindow, from: nil)
        surface.sendPointerExit(
            x: Float(pt.x),
            y: Float(pt.y),
            timeMs: event.timestamp * 1_000.0,
            modifiers: modifierBits(event.modifierFlags)
        )
    }

    public override func rightMouseDown(with event: NSEvent) {
        surface.requestFocus()
        dispatchMouse(event, phase: 0, button: 2)
    }

    public override func rightMouseDragged(with event: NSEvent) {
        dispatchMouse(event, phase: 1, button: 2)
    }

    public override func rightMouseUp(with event: NSEvent) {
        dispatchMouse(event, phase: 2, button: 2)
    }

    public override func scrollWheel(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        let precise = event.hasPreciseScrollingDeltas
        let factor: CGFloat = precise ? 1.0 : 40.0
        let dx = Float(-event.scrollingDeltaX * factor)
        let dy = Float(-event.scrollingDeltaY * factor)
        let flags = event.modifierFlags
        if flags.contains(.command) || flags.contains(.control) {
            let deviceUp = event.isDirectionInvertedFromDevice ? dy : -dy
            let zoomDelta = deviceUp * 0.004
            let scale = min(max(exp(zoomDelta), 0.1), 10.0)
            if scale.isFinite && scale != 1.0 {
                surface.sendPointer(
                    phase: 5,
                    x: Float(pt.x),
                    y: Float(pt.y),
                    timeMs: event.timestamp * 1_000.0,
                    modifiers: modifierBits(flags),
                    zoom: scale
                )
            }
            return
        }
        surface.sendScroll(
            x: Float(pt.x),
            y: Float(pt.y),
            timeMs: event.timestamp * 1_000.0,
            modifiers: modifierBits(flags),
            deltaX: dx,
            deltaY: dy,
            scrollPhase: scrollPhaseCode(phase: event.phase, momentum: event.momentumPhase),
            trackpad: precise
        )
    }

    public override func magnify(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        let scale = min(max(exp(Float(event.magnification)), 0.1), 10.0)
        if scale.isFinite && scale != 1.0 {
            surface.sendPointer(
                phase: 5,
                x: Float(pt.x),
                y: Float(pt.y),
                timeMs: event.timestamp * 1_000.0,
                modifiers: modifierBits(event.modifierFlags),
                zoom: scale
            )
        }
    }

    private func modifierBits(_ flags: NSEvent.ModifierFlags) -> UInt32 {
        var bits: UInt32 = 0
        if flags.contains(.shift) { bits |= 1 }
        if flags.contains(.control) { bits |= 2 }
        if flags.contains(.option) { bits |= 4 }
        if flags.contains(.command) { bits |= 8 }
        return bits
    }

    private func scrollPhaseCode(phase: NSEvent.Phase, momentum: NSEvent.Phase) -> UInt32 {
        if !phase.isEmpty {
            if phase.contains(.cancelled) { return 5 }
            if phase.contains(.ended) { return 4 }
            if phase.contains(.began) { return 2 }
            if phase.contains(.mayBegin) { return 1 }
            return 3
        }
        if momentum.contains(.ended) || momentum.contains(.cancelled) { return 8 }
        if momentum.contains(.began) { return 6 }
        return momentum.isEmpty ? 0 : 7
    }

    private func shortcutCharacter(_ event: NSEvent) -> Character? {
        guard let text = event.charactersIgnoringModifiers,
              text.count == 1,
              let ch = text.first,
              ch.unicodeScalars.allSatisfy({ !CharacterSet.controlCharacters.contains($0) })
        else { return nil }
        return ch
    }

    private func objectString(_ value: Any) -> String? {
        if let str = value as? String { return str }
        if let attr = value as? NSAttributedString { return attr.string }
        return nil
    }
}
