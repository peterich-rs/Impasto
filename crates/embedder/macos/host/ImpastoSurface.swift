import AppKit
import CImpastoMacOS
import Foundation
import QuartzCore

private final class SurfaceCallbackBox {
    weak var surface: ImpastoSurface?
    init(_ surface: ImpastoSurface) { self.surface = surface }
}

public struct ImpastoDragRegion: Equatable, Sendable {
    public let bounds: CGRect
    public let isDrag: Bool

    public init(bounds: CGRect, isDrag: Bool) {
        self.bounds = bounds
        self.isDrag = isDrag
    }

    static func decodeArray(json: String) -> [ImpastoDragRegion] {
        struct WireRegion: Decodable {
            let x: CGFloat
            let y: CGFloat
            let w: CGFloat
            let h: CGFloat
            let kind: String
        }
        guard let decoded = try? JSONDecoder().decode([WireRegion].self, from: Data(json.utf8)) else {
            return []
        }
        return decoded.map {
            ImpastoDragRegion(
                bounds: CGRect(x: $0.x, y: $0.y, width: $0.w, height: $0.h),
                isDrag: $0.kind == "drag"
            )
        }
    }
}

/// Embeddable visual surface (`ImpastoSurface`) strongly owned by one `ImpastoWindow`.
@MainActor
public final class ImpastoSurface {
    public private(set) weak var window: ImpastoWindow?
    private(set) var handle: OpaquePointer?
    private var attachedLayerId: UInt64 = 0
    private var attachedScript: ImpastoScriptContext?
    private weak var drawableLayer: CAMetalLayer?
    weak var attachedView: ImpastoView?
    let platformViews = ImpastoPlatformViews()
    private lazy var externalTextures = ExternalTextureRegistry { [weak self] in self?.handle }

    public var onImeUpdate: ((String) -> Void)?
    public var onDragRegions: (([ImpastoDragRegion]) -> Void)?
    public var onRequestExit: (() -> Void)?

    init?(
        window: ImpastoWindow,
        bounds: CGRect,
        scale: CGFloat,
        backdropArgb: UInt32,
        stateGroup: SharedStateGroup?,
        restoredState: String?
    ) {
        guard let winHandle = window.handle else { return nil }
        self.window = window

        let box = SurfaceCallbackBox(self)
        let ctx = Unmanaged.passRetained(box).toOpaque()
        var callbacks = ImpastoMacOSSurfaceCallbacks(
            context: ctx,
            ime_update: { context, jsonPtr in
                guard let context, let jsonPtr else { return }
                let box = Unmanaged<SurfaceCallbackBox>.fromOpaque(context).takeUnretainedValue()
                let json = String(cString: jsonPtr)
                MainActor.assumeIsolated {
                    box.surface?.attachedView?.applyImeUpdate(json: json)
                    box.surface?.onImeUpdate?(json)
                }
            },
            window_drag_regions: { context, jsonPtr in
                guard let context, let jsonPtr else { return }
                let box = Unmanaged<SurfaceCallbackBox>.fromOpaque(context).takeUnretainedValue()
                let regions = ImpastoDragRegion.decodeArray(json: String(cString: jsonPtr))
                MainActor.assumeIsolated {
                    box.surface?.applyDragRegions(regions)
                }
            },
            compositor_layers: { context, count in
                guard let context else { return false }
                let box = Unmanaged<SurfaceCallbackBox>.fromOpaque(context).takeUnretainedValue()
                return MainActor.assumeIsolated {
                    guard let surf = box.surface, let h = surf.handle,
                          let layers = surf.platformViews.layers(count: count)
                    else { return false }
                    let ptrs: [UnsafeMutableRawPointer?] = layers.map { Unmanaged.passUnretained($0).toOpaque() }
                    return ptrs.withUnsafeBufferPointer {
                        impasto_macos_surface_compositor_layers(h, $0.baseAddress, $0.count)
                    }
                }
            },
            composed_frame: { context, textPtr in
                guard let context, let textPtr else { return false }
                let box = Unmanaged<SurfaceCallbackBox>.fromOpaque(context).takeUnretainedValue()
                let text = String(cString: textPtr)
                return MainActor.assumeIsolated {
                    guard let surf = box.surface, let h = surf.handle,
                          let frame = try? JSONDecoder().decode(ImpastoComposedFrame.self, from: Data(text.utf8))
                    else { return false }
                    let ok = surf.platformViews.commit(frame)
                    impasto_macos_surface_compositor_ack(h, frame.serial, ok)
                    return true
                }
            },
            request_exit: { context in
                guard let context else { return }
                let box = Unmanaged<SurfaceCallbackBox>.fromOpaque(context).takeUnretainedValue()
                MainActor.assumeIsolated { box.surface?.onRequestExit?() }
            },
            release: { context in
                guard let context else { return }
                Unmanaged<SurfaceCallbackBox>.fromOpaque(context).release()
            }
        )
        let created: OpaquePointer? = withOptionalCString(restoredState) { restoredC in
            impasto_macos_surface_create(
                winHandle,
                Float(bounds.origin.x),
                Float(bounds.origin.y),
                Float(bounds.size.width),
                Float(bounds.size.height),
                Float(max(1.0, scale)),
                backdropArgb,
                stateGroup?.handle,
                restoredC,
                &callbacks
            )
        }
        guard let created else { return nil }
        self.handle = created
    }

    public func attach(to view: NSView, layer: CAMetalLayer, scale: CGFloat) {
        guard let h = handle else { return }
        if attachedLayerId != 0 {
            detachLayer()
        }
        drawableLayer = layer
        platformViews.attach(to: view)
        let rawLayer = Unmanaged.passUnretained(layer).toOpaque()
        attachedLayerId = impasto_macos_surface_attach_layer(
            h,
            rawLayer,
            Float(view.bounds.width),
            Float(view.bounds.height),
            Float(max(1.0, scale))
        )
        externalTextures.setActive(attachedLayerId != 0)
    }

    public func updateBounds(_ frameInWindow: CGRect, scale: CGFloat) {
        guard let h = handle else { return }
        platformViews.resize()
        impasto_macos_surface_update_bounds(
            h,
            Float(frameInWindow.origin.x),
            Float(frameInWindow.origin.y),
            Float(frameInWindow.size.width),
            Float(frameInWindow.size.height),
            Float(max(1.0, scale))
        )
    }

    public func detachLayer() {
        externalTextures.setActive(false)
        platformViews.detach()
        drawableLayer = nil
        guard let h = handle, attachedLayerId != 0 else { return }
        let id = attachedLayerId
        attachedLayerId = 0
        impasto_macos_surface_detach_layer(h, id)
    }

    public var currentScript: ImpastoScriptContext? { attachedScript }

    @discardableResult
    public func attachScript(
        _ script: ImpastoScriptContext,
        restoreFromSurfaceState: Bool = true
    ) -> UInt64 {
        guard let h = handle, let s = script.handle else { return 0 }
        let generation = impasto_macos_surface_attach_script(h, s, restoreFromSurfaceState)
        if generation != 0 {
            attachedScript = script
        }
        return generation
    }

    public func detachScript(keepSnapshot: Bool = true) -> ImpastoScriptContext? {
        guard let h = handle else { return nil }
        let detached = impasto_macos_surface_detach_script(h, keepSnapshot)
        let previous = attachedScript
        attachedScript = nil
        return detached ? previous : nil
    }

    @discardableResult
    public func evictScript(keepSnapshot: Bool = true) -> UInt64 {
        guard let h = handle else { return 0 }
        let revoked = impasto_macos_surface_evict_script(h, keepSnapshot)
        let evicted = attachedScript
        attachedScript = nil
        evicted?.close()
        return revoked
    }

    public func exportState() -> String? {
        guard let h = handle else { return nil }
        let needed = impasto_macos_surface_export_state(h, nil, 0)
        guard needed > 0 else { return nil }
        var buf = [UInt8](repeating: 0, count: Int(needed))
        let written = buf.withUnsafeMutableBufferPointer {
            impasto_macos_surface_export_state(h, $0.baseAddress, $0.count)
        }
        guard written > 0 else { return nil }
        return String(decoding: buf.prefix(Int(written)), as: UTF8.self)
    }

    public func importState(_ snapshot: String?) {
        guard let h = handle else { return }
        withOptionalCString(snapshot) { impasto_macos_surface_import_state(h, $0) }
    }

    public var snapshotTier: ImpastoSnapshotTier {
        guard let h = handle else { return .none }
        return ImpastoSnapshotTier(rawValue: impasto_macos_surface_snapshot_tier(h)) ?? .none
    }

    public func requestFocus() {
        guard let h = handle else { return }
        impasto_macos_surface_request_focus(h)
    }

    public func invalidate() {
        guard let h = handle else { return }
        impasto_macos_surface_invalidate(h)
    }

    @discardableResult
    public func registerPlatformView(_ kind: String, factory: @escaping (UInt64) -> NSView) -> Bool {
        guard platformViews.register(kind, factory: factory) else { return false }
        invalidate()
        return true
    }

    public func unregisterPlatformView(_ kind: String) {
        platformViews.unregister(kind)
        invalidate()
    }

    public func makeExternalTexture(named name: String) -> ImpastoExternalTexture? {
        externalTextures.register(name, device: drawableLayer?.device)
    }

    public func unregisterExternalTexture(named name: String) {
        externalTextures.unregister(name)
    }

    func applyDragRegions(_ regions: [ImpastoDragRegion]) {
        attachedView?.applyDragRegions(regions)
        onDragRegions?(regions)
    }

    func setDefaultTitlebarRect(_ rect: CGRect) {
        attachedView?.setDefaultTitlebarRect(rect)
    }

    func attachAccessibilityView(_ view: NSView) {
        guard let h = handle else { return }
        impasto_macos_surface_attach_view(h, Unmanaged.passUnretained(view).toOpaque())
    }

    func detachAccessibilityView() {
        guard let h = handle else { return }
        impasto_macos_surface_detach_view(h)
    }

    func accessibilityQueried() {
        guard let h = handle else { return }
        impasto_macos_surface_accessibility_queried(h)
    }

    func accessibilityChildren() -> [Any] {
        guard let h = handle, let raw = impasto_macos_surface_accessibility_children(h) else {
            return []
        }
        return Unmanaged<NSArray>.fromOpaque(raw).takeRetainedValue() as? [Any] ?? []
    }

    public func sendPointer(
        pointerId: UInt32 = 0,
        phase: UInt32,
        x: Float,
        y: Float,
        timeMs: Double,
        button: UInt32 = 0,
        buttons: UInt32 = 0,
        modifiers: UInt32 = 0,
        deltaX: Float = 0,
        deltaY: Float = 0,
        zoom: Float = 0
    ) {
        guard let h = handle else { return }
        impasto_macos_surface_pointer(
            h, pointerId, phase, x, y, timeMs, button, buttons, modifiers, deltaX, deltaY, zoom
        )
    }

    public func sendPointerExit(x: Float, y: Float, timeMs: Double, modifiers: UInt32) {
        guard let h = handle else { return }
        impasto_macos_surface_pointer_exit(h, x, y, timeMs, modifiers)
    }

    public func sendScroll(
        x: Float,
        y: Float,
        timeMs: Double,
        modifiers: UInt32,
        deltaX: Float,
        deltaY: Float,
        scrollPhase: UInt32,
        trackpad: Bool
    ) {
        guard let h = handle else { return }
        impasto_macos_surface_scroll(h, x, y, timeMs, modifiers, deltaX, deltaY, scrollPhase, trackpad)
    }

    @discardableResult
    public func sendKeyDown(_ key: String, modifiers: UInt32, shift: Bool) -> Bool {
        guard let h = handle else { return false }
        return key.withCString { impasto_macos_surface_key_down(h, $0, modifiers, shift) }
    }

    @discardableResult
    public func sendKeyUp(_ key: String, modifiers: UInt32, shift: Bool) -> Bool {
        guard let h = handle else { return false }
        return key.withCString { impasto_macos_surface_key_up(h, $0, modifiers, shift) }
    }

    public func sendFlagsChanged(modifiers: UInt32) {
        guard let h = handle else { return }
        impasto_macos_surface_flags_changed(h, modifiers)
    }

    @discardableResult
    func performCommand(selector: Selector) -> Bool {
        guard let h = handle else { return false }
        return NSStringFromSelector(selector).withCString {
            impasto_macos_surface_command_by_selector(h, $0)
        }
    }

    func sendEditAction(_ action: UInt32) {
        guard let h = handle else { return }
        impasto_macos_surface_edit_action(h, action)
    }

    func imeInsert(_ text: String) {
        guard let h = handle else { return }
        text.withCString { impasto_macos_surface_ime_insert(h, $0) }
    }

    func imeSetMarked(_ text: String) {
        guard let h = handle else { return }
        text.withCString { impasto_macos_surface_ime_set_marked(h, $0) }
    }

    func imeUnmark() {
        guard let h = handle else { return }
        impasto_macos_surface_ime_unmark(h)
    }

    func imeRanges() -> (selection: NSRange, marked: NSRange?) {
        guard let h = handle else { return (NSRange(location: 0, length: 0), nil) }
        var selLoc = 0
        var selLen = 0
        var markLoc = 0
        var markLen = 0
        let hasMarked = impasto_macos_surface_ime_ranges(h, &selLoc, &selLen, &markLoc, &markLen)
        let selection = NSRange(location: selLoc, length: selLen)
        return (selection, hasMarked ? NSRange(location: markLoc, length: markLen) : nil)
    }

    func imeCaretRect() -> CGRect? {
        guard let h = handle else { return nil }
        var x: Float = 0
        var y: Float = 0
        var w: Float = 0
        var hRect: Float = 0
        guard impasto_macos_surface_ime_caret_rect(h, &x, &y, &w, &hRect) else { return nil }
        return CGRect(x: CGFloat(x), y: CGFloat(y), width: CGFloat(w), height: CGFloat(hRect))
    }

    public func close() {
        detachAccessibilityView()
        attachedView = nil
        externalTextures.close()
        detachLayer()
        attachedScript = nil
        if let h = handle {
            handle = nil
            impasto_macos_surface_close(h)
        }
    }

    deinit {
        if let h = handle {
            impasto_macos_surface_close(h)
        }
    }
}
