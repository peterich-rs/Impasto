import AppKit
import Metal
import QuartzCore

/// Embeddable AppKit `NSView` rendering one `ImpastoSurface` via `CAMetalLayer`.
@MainActor
public final class ImpastoView: NSView {
    public let surface: ImpastoSurface
    private let metalLayer = CAMetalLayer()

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
    public override var acceptsFirstResponder: Bool { true }

    public override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let win = window {
            let scale = win.backingScaleFactor > 0 ? win.backingScaleFactor : 2.0
            syncLayer(scale: scale)
            surface.attach(to: self, layer: metalLayer, scale: scale)
            updateSurfaceBounds()
        } else {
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
        window?.makeFirstResponder(self)
        surface.requestFocus()
        dispatchMouse(event, phase: 0, button: 1)
    }

    public override func mouseDragged(with event: NSEvent) {
        dispatchMouse(event, phase: 1, button: 1)
    }

    public override func mouseUp(with event: NSEvent) {
        dispatchMouse(event, phase: 2, button: 1)
    }

    public override func mouseMoved(with event: NSEvent) {
        dispatchMouse(event, phase: 1, button: 0)
    }

    public override func rightMouseDown(with event: NSEvent) {
        surface.requestFocus()
        dispatchMouse(event, phase: 0, button: 2)
    }

    public override func rightMouseUp(with event: NSEvent) {
        dispatchMouse(event, phase: 2, button: 2)
    }

    public override func scrollWheel(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        surface.sendPointer(
            phase: 4,
            x: Float(pt.x),
            y: Float(pt.y),
            timeMs: event.timestamp * 1_000.0,
            modifiers: modifierBits(event.modifierFlags),
            deltaX: Float(-event.scrollingDeltaX),
            deltaY: Float(-event.scrollingDeltaY)
        )
    }

    public override func magnify(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        surface.sendPointer(
            phase: 5,
            x: Float(pt.x),
            y: Float(pt.y),
            timeMs: event.timestamp * 1_000.0,
            modifiers: modifierBits(event.modifierFlags),
            zoom: Float(1.0 + event.magnification)
        )
    }

    private func modifierBits(_ flags: NSEvent.ModifierFlags) -> UInt32 {
        var bits: UInt32 = 0
        if flags.contains(.shift) { bits |= 1 }
        if flags.contains(.control) { bits |= 2 }
        if flags.contains(.option) { bits |= 4 }
        if flags.contains(.command) { bits |= 8 }
        return bits
    }
}
