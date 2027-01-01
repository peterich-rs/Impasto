#if SWIFT_PACKAGE
import CImpastoIOS
#endif
import QuartzCore
import UIKit
import os.signpost

private let renderLog = OSLog(subsystem: "dev.impasto", category: .pointsOfInterest)

private final class SurfaceCallbackBox: @unchecked Sendable {
    @MainActor weak var surface: ImpastoSurface?
}

private func receiveSurfaceEvent(
    _ rawContext: UnsafeMutableRawPointer?,
    _ kind: UInt32,
    _ value: UInt64,
    _ bytes: UnsafePointer<UInt8>?,
    _ length: Int
) {
    guard let rawContext else { return }
    let box = Unmanaged<SurfaceCallbackBox>.fromOpaque(rawContext).takeUnretainedValue()
    let message = bytes.map {
        String(decoding: UnsafeBufferPointer(start: $0, count: length), as: UTF8.self)
    } ?? ""
    if Thread.isMainThread && (8...13).contains(kind) {
        MainActor.assumeIsolated {
            box.surface?.receive(kind, value: value, message: message)
        }
        return
    }
    DispatchQueue.main.async {
        box.surface?.receive(kind, value: value, message: message)
    }
}

private func releaseSurfaceCallbackBox(_ rawContext: UnsafeMutableRawPointer?) {
    guard let rawContext else { return }
    Unmanaged<SurfaceCallbackBox>.fromOpaque(rawContext).release()
}

/// Embeddable visual surface (`ImpastoSurface`) strongly owned by one `ImpastoWindow`.
@MainActor
public final class ImpastoSurface {
    public enum FirstFrame {
        case presented
        case submitted
    }

    public enum SnapshotError: Error {
        case unavailable
        case invalidSize
        case captureFailed
    }

    public private(set) weak var window: ImpastoWindow?
    private(set) var handle: OpaquePointer?
    public var onFirstFrame: ((FirstFrame) -> Void)?
    public var onRestorationChanged: (() -> Void)?

    private weak var controller: ImpastoViewController?
    private weak var boundView: MetalView?
    private var attachedScript: ImpastoScriptContext?
    private var activeLayer: AttachedLayer?
    private var retiring: AttachedLayer?
    private var retirementPollScheduled = false
    private let platformViews = ImpastoPlatformViews()
    private lazy var externalTextures = ExternalTextureRegistry { [weak self] in self?.handle }
    private(set) var backEnabled = false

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

        let box = SurfaceCallbackBox()
        let ctx = Unmanaged.passRetained(box).toOpaque()
        let created: OpaquePointer? = withOptionalCString(restoredState) { restoredC in
            impasto_ios_surface_create(
                winHandle,
                Float(bounds.origin.x),
                Float(bounds.origin.y),
                Float(bounds.size.width),
                Float(bounds.size.height),
                Float(max(1.0, scale)),
                backdropArgb,
                stateGroup?.handle,
                restoredC,
                ctx,
                receiveSurfaceEvent,
                releaseSurfaceCallbackBox
            )
        }
        guard let created else { return nil }
        self.handle = created
        box.surface = self
        #if DEBUG
        ImpastoDevelopmentSession.current?.attach(owner: self) { [weak self] revision in
            guard let h = self?.handle else { return }
            impasto_ios_surface_development_file(h, revision)
        }
        #endif
    }

    public var currentScript: ImpastoScriptContext? { attachedScript }

    @discardableResult
    public func attachScript(
        _ script: ImpastoScriptContext,
        restoreFromSurfaceState: Bool = true
    ) -> UInt64 {
        guard let h = handle, let s = script.handle else { return 0 }
        let generation = impasto_ios_surface_attach_script(h, s, restoreFromSurfaceState)
        if generation != 0 {
            attachedScript = script
        }
        return generation
    }

    public func detachScript(keepSnapshot: Bool = true) -> ImpastoScriptContext? {
        guard let h = handle else { return nil }
        let detached = impasto_ios_surface_detach_script(h, keepSnapshot)
        let previous = attachedScript
        attachedScript = nil
        return detached ? previous : nil
    }

    @discardableResult
    public func evictScript(keepSnapshot: Bool = true) -> UInt64 {
        guard let h = handle else { return 0 }
        let revoked = impasto_ios_surface_evict_script(h, keepSnapshot)
        let evicted = attachedScript
        attachedScript = nil
        evicted?.close()
        return revoked
    }

    public func exportState() -> String? {
        guard let h = handle else { return nil }
        let needed = impasto_ios_surface_export_state(h, nil, 0)
        guard needed > 0 else { return nil }
        var bytes = [UInt8](repeating: 0, count: needed)
        let count = bytes.withUnsafeMutableBufferPointer {
            impasto_ios_surface_export_state(h, $0.baseAddress, $0.count)
        }
        guard count > 0, count <= bytes.count else { return nil }
        return String(bytes: bytes.prefix(count), encoding: .utf8)
    }

    public func importState(_ snapshot: String?) {
        guard let h = handle else { return }
        withOptionalCString(snapshot) { impasto_ios_surface_import_state(h, $0) }
    }

    public var snapshotTier: ImpastoSnapshotTier {
        guard let h = handle else { return .none }
        return ImpastoSnapshotTier(rawValue: impasto_ios_surface_snapshot_tier(h)) ?? .none
    }

    public func requestFocus() {
        guard let h = handle else { return }
        impasto_ios_surface_request_focus(h)
    }

    public func invalidate() {
        guard let h = handle else { return }
        impasto_ios_surface_invalidate(h)
    }

    @discardableResult
    public func registerPlatformView(_ kind: String, factory: @escaping (UInt64) -> UIView) -> Bool {
        guard handle != nil, platformViews.register(kind, factory: factory) else { return false }
        invalidate()
        return true
    }

    public func unregisterPlatformView(_ kind: String) {
        platformViews.unregister(kind)
        invalidate()
    }

    public func makeExternalTexture(named name: String) -> ImpastoExternalTexture? {
        guard handle != nil else { return nil }
        return externalTextures.register(name, device: activeLayer?.layer.device)
    }

    public func unregisterExternalTexture(named name: String) {
        externalTextures.unregister(name)
    }

    public func captureSnapshot() throws -> UIImage {
        guard let activeLayer, !activeLayer.waitingForFrame,
              let content = controller?.viewIfLoaded ?? boundView,
              content.window != nil,
              controller?.isShieldingSnapshot != true
        else { throw SnapshotError.unavailable }

        let bounds = content.bounds
        let size = activeLayer.layer.drawableSize
        guard bounds.width > 0, bounds.height > 0,
              size.width > 0, size.height > 0, size.width * size.height <= 16 * 1024 * 1024
        else { throw SnapshotError.invalidSize }
        guard let srgb = CGColorSpace(name: CGColorSpace.sRGB),
              let bitmap = CGContext(
                data: nil, width: Int(size.width), height: Int(size.height),
                bitsPerComponent: 8, bytesPerRow: 0, space: srgb,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
              )
        else { throw SnapshotError.captureFailed }

        bitmap.translateBy(x: 0, y: size.height)
        bitmap.scaleBy(x: size.width / bounds.width, y: -size.height / bounds.height)
        UIGraphicsPushContext(bitmap)
        let captured = content.drawHierarchy(in: CGRect(origin: .zero, size: bounds.size), afterScreenUpdates: true)
        UIGraphicsPopContext()
        guard self.activeLayer?.id == activeLayer.id,
              activeLayer.layer.drawableSize == size, content.bounds == bounds
        else { throw SnapshotError.unavailable }
        guard captured, let image = bitmap.makeImage() else { throw SnapshotError.captureFailed }
        return UIImage(cgImage: image, scale: CGFloat(activeLayer.metrics.scale), orientation: .up)
    }

    public func close() {
        #if DEBUG
        ImpastoDevelopmentSession.current?.detach(owner: self)
        #endif
        externalTextures.close()
        controller?.cancelPointers()
        controller?.clearPlatformInput()
        platformViews.detach()
        retireLayer()
        attachedScript = nil
        if let h = handle {
            handle = nil
            impasto_ios_surface_close(h)
        }
    }

    deinit {
        guard let h = handle else { return }
        let address = UInt(bitPattern: h)
        DispatchQueue.main.async {
            impasto_ios_surface_close(OpaquePointer(bitPattern: address))
        }
    }

    // ---- ViewController / View integration ----

    func accessibilityView(for id: UInt64) -> UIView? {
        platformViews.accessibilityView(for: id)
    }

    func inspect(_ candidate: ImpastoViewController) {
        guard handle != nil, candidate.allowsAttachment else { return }
        if controller !== candidate {
            guard candidate.isVisible, candidate.drawableView.window != nil,
                  controller?.isVisible != true
            else { return }
            controller = candidate
            window?.primaryViewController = candidate
            window?.runtime?.notifyAttached(candidate)
        }
        guard controller === candidate, let h = handle else { return }
        let view = candidate.drawableView
        boundView = view
        let presentation = candidate.presentation
        if presentation == .detached || presentation == .hidden || presentation == .paused {
            candidate.cancelPointers()
        }
        if !candidate.hasWindowFocus { candidate.cancelBackGesture() }
        window?.setLifecycle(presentation, focused: candidate.hasWindowFocus)
        candidate.textInput.setFocusAllowed(candidate.hasWindowFocus)
        guard presentation == .resumed || presentation == .inactive,
              let scene = view.window?.windowScene,
              let metrics = ViewMetrics(view)
        else {
            candidate.cancelPointers()
            retireLayer()
            return
        }
        window?.bindScene(scene)
        window?.updateSettings(for: candidate.traitCollection)
        updateSemanticsDemand(candidate)
        syncMetalLayer(view: view, metrics: metrics, handle: h)
    }

    func inspectEmbeddedView(
        _ view: MetalView,
        lifecycle: Lifecycle? = nil,
        focused: Bool? = nil,
        traits: UITraitCollection? = nil
    ) {
        guard let h = handle else { return }
        if controller != nil && controller?.isVisible == true { return }
        boundView = view
        let resolvedLifecycle: Lifecycle = if let lifecycle {
            lifecycle
        } else if let scene = view.window?.windowScene, !view.isHidden, view.window?.isHidden != true {
            switch scene.activationState {
            case .foregroundActive: .resumed
            case .foregroundInactive: .inactive
            case .background: .paused
            case .unattached: .detached
            @unknown default: .hidden
            }
        } else if view.window?.windowScene != nil {
            .hidden
        } else {
            .detached
        }
        let resolvedFocus = focused ?? (resolvedLifecycle == .resumed && view.window?.isKeyWindow == true)
        window?.setLifecycle(resolvedLifecycle, focused: resolvedFocus)
        guard resolvedLifecycle == .resumed || resolvedLifecycle == .inactive,
              let scene = view.window?.windowScene,
              let metrics = ViewMetrics(view)
        else {
            view.cancelPointers()
            retireLayer()
            return
        }
        window?.bindScene(scene)
        if let traits {
            window?.updateSettings(for: traits)
        }
        syncMetalLayer(view: view, metrics: metrics, handle: h)
    }

    private func syncMetalLayer(view: MetalView, metrics: ViewMetrics, handle h: OpaquePointer) {
        guard retiring == nil else { return }
        let origin = view.window.map { view.convert(view.bounds.origin, to: $0) } ?? .zero
        if let active = activeLayer {
            if active.metrics != metrics || active.origin != origin {
                metrics.apply(to: view.metalLayer)
                platformViews.updateDrawableSizes()
                impasto_ios_surface_resize(
                    h, active.id,
                    Float(origin.x), Float(origin.y),
                    metrics.width, metrics.height, metrics.scale,
                    metrics.left, metrics.top, metrics.right, metrics.bottom
                )
                activeLayer?.metrics = metrics
                activeLayer?.origin = origin
            }
            return
        }
        guard view.metalLayer.device != nil else { return }
        metrics.apply(to: view.metalLayer)
        let layerPointer = Unmanaged.passUnretained(view.metalLayer).toOpaque()
        let id = impasto_ios_surface_attach_layer(
            h, layerPointer, metrics.width, metrics.height, metrics.scale,
            metrics.left, metrics.top, metrics.right, metrics.bottom
        )
        guard id != 0 else { return }
        activeLayer = AttachedLayer(id: id, layer: view.metalLayer, metrics: metrics, origin: origin)
        platformViews.attach(over: view)
        externalTextures.setActive(true)
        controller?.showWaitingForFrame()
    }

    func updateSemanticsDemand(_ candidate: ImpastoViewController) {
        guard controller === candidate, let h = handle else { return }
        let enabled = candidate.needsAccessibility
        impasto_ios_surface_semantics_enabled(h, enabled, enabled)
    }

    func withEventDispatch<R>(_ body: () -> R) -> R {
        guard let window else { return body() }
        return window.withEventDispatch(body)
    }

    func pointer(
        _ candidate: ImpastoViewController?, _ sample: PointerSample,
        history: [ImpastoIOSPointerPoint] = []
    ) -> Bool {
        guard (candidate == nil || controller === candidate),
              let h = handle, let activeLayer
        else { return false }
        if sample.phase != .cancel && window?.currentLifecycle != .resumed { return false }
        if sample.phase == .down {
            requestFocus()
        }
        os_signpost(
            .event, log: renderLog, name: "Pointer Input",
            "phase=%u id=%llu", sample.phase.rawValue, sample.id
        )
        withEventDispatch {
            if !history.isEmpty {
                let point = ImpastoIOSPointerPoint(
                    x: Float(sample.point.x), y: Float(sample.point.y), seconds: sample.time
                )
                history.withUnsafeBufferPointer { positions in
                    impasto_ios_surface_pointer_move(
                        h, activeLayer.id, sample.id, sample.kind, point, sample.buttons, sample.modifiers,
                        sample.pencil?.force ?? 0, sample.pencil?.radius ?? 0,
                        sample.pencil?.altitude ?? 0, sample.pencil?.azimuth ?? 0,
                        positions.baseAddress, positions.count
                    )
                }
            } else if let pencil = sample.pencil {
                impasto_ios_surface_pen(
                    h, activeLayer.id, sample.id, sample.phase.rawValue,
                    Float(sample.point.x), Float(sample.point.y), sample.time,
                    pencil.force, pencil.radius, pencil.altitude, pencil.azimuth, sample.modifiers
                )
            } else {
                impasto_ios_surface_pointer(
                    h, sample.id, sample.kind, sample.phase.rawValue,
                    Float(sample.point.x), Float(sample.point.y), sample.time,
                    sample.button, sample.buttons, sample.modifiers,
                    Float(sample.delta.x), Float(sample.delta.y), sample.zoom
                )
            }
        }
        return true
    }

    func key(
        _ candidate: ImpastoViewController?,
        name: String,
        modifiers: UInt32,
        released: Bool = false,
        embeddedFocused: Bool = false
    ) -> Bool {
        guard (candidate == nil || controller === candidate),
              (candidate?.hasWindowFocus ?? embeddedFocused),
              let h = handle, let activeLayer
        else { return false }
        withEventDispatch {
            name.withCString {
                if released { impasto_ios_surface_key_up(h, activeLayer.id, $0, modifiers) }
                else { impasto_ios_surface_key(h, activeLayer.id, $0, modifiers) }
            }
        }
        return true
    }

    func replaceEditing(
        _ candidate: ImpastoViewController, client: UInt64, sequence: UInt64,
        snapshot: ImpastoTextSnapshot
    ) {
        guard controller === candidate, let h = handle, let activeLayer else { return }
        let bytes = Data(snapshot.text.utf8)
        withEventDispatch {
            bytes.withUnsafeBytes { text in
                impasto_ios_surface_ime_replace(
                    h, activeLayer.id, client, sequence,
                    text.bindMemory(to: UInt8.self).baseAddress, text.count,
                    snapshot.start, snapshot.end, snapshot.composeStart, snapshot.composeEnd
                )
            }
        }
    }

    func dismissEditing(_ candidate: ImpastoViewController, client: UInt64) {
        guard controller === candidate, let h = handle, let activeLayer else { return }
        withEventDispatch {
            impasto_ios_surface_ime_dismiss(h, activeLayer.id, client)
        }
    }

    func editingAction(_ candidate: ImpastoViewController, client: UInt64, action: Int32) {
        guard controller === candidate, let h = handle, let activeLayer else { return }
        withEventDispatch {
            impasto_ios_surface_ime_action(h, activeLayer.id, client, action)
        }
    }

    func updateKeyboard(
        _ candidate: ImpastoViewController, bottom: CGFloat, occlusion: CGRect,
        durationMs: UInt32, curve: Int32
    ) {
        guard controller === candidate, let h = handle, let activeLayer,
              activeLayer.keyboardBottom != bottom || activeLayer.keyboardOcclusion != occlusion ||
              activeLayer.keyboardDurationMs != durationMs || activeLayer.keyboardCurve != curve
        else { return }
        self.activeLayer?.keyboardBottom = bottom
        self.activeLayer?.keyboardOcclusion = occlusion
        self.activeLayer?.keyboardDurationMs = durationMs
        self.activeLayer?.keyboardCurve = curve
        impasto_ios_surface_keyboard_geometry(
            h, activeLayer.id, Float(bottom), Float(occlusion.minX), Float(occlusion.minY),
            Float(occlusion.width), Float(occlusion.height), durationMs, curve
        )
    }

    func semanticsAction(
        _ candidate: ImpastoViewController, node: UInt64, action: ImpastoSemanticsAction,
        dx: CGFloat = 0, dy: CGFloat = 0, start: UInt32 = 0, end: UInt32 = 0, text: String = ""
    ) -> Bool {
        guard controller === candidate, candidate.hasWindowFocus,
              let h = handle, let activeLayer
        else { return false }
        let bytes = Data(text.utf8)
        withEventDispatch {
            bytes.withUnsafeBytes { text in
                impasto_ios_surface_semantics_action(
                    h, activeLayer.id, node, action.rawValue, Float(dx), Float(dy), start, end,
                    text.bindMemory(to: UInt8.self).baseAddress, text.count
                )
            }
        }
        return true
    }

    func back(_ candidate: ImpastoViewController, phase: UInt32, progress: Float, fromRight: Bool) -> Bool {
        guard controller === candidate, phase == 2 || candidate.hasWindowFocus,
              let h = handle, let activeLayer
        else { return false }
        withEventDispatch {
            impasto_ios_surface_back(h, activeLayer.id, phase, progress, fromRight)
        }
        return true
    }

    func retireLayer() {
        externalTextures.setActive(false)
        guard let activeLayer, let h = handle else { return }
        self.activeLayer = nil
        platformViews.detach()
        controller?.clearPlatformInput()
        retiring = activeLayer
        impasto_ios_surface_detach_layer(h, activeLayer.id)
        scheduleRetirementPoll()
    }

    private func pollRetirement() {
        guard let h = handle, let retiring else { return }
        if impasto_ios_surface_layer_dropped(h, retiring.id) {
            self.retiring = nil
            if let controller {
                inspect(controller)
            } else if let embedded = boundView?.owner as? ImpastoView {
                embedded.refreshEmbeddedSurface()
            } else if let boundView {
                inspectEmbeddedView(boundView)
            }
            return
        }
        scheduleRetirementPoll()
    }

    private func scheduleRetirementPoll() {
        guard !retirementPollScheduled else { return }
        retirementPollScheduled = true
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(16)) { [weak self] in
            guard let self else { return }
            retirementPollScheduled = false
            pollRetirement()
        }
    }

    fileprivate func receive(_ kind: UInt32, value: UInt64, message: String) {
        switch kind {
        case UInt32(IMPASTO_IOS_EVENT_FRAME_SUBMITTED):
            waitForPresentation(layerID: value)
        case UInt32(IMPASTO_IOS_EVENT_FRAME_PRESENTED):
            finishFirstFrame(layerID: value, result: .presented)
        case UInt32(IMPASTO_IOS_EVENT_IME):
            guard activeLayer?.id == value, let controller,
                  let state = try? JSONDecoder().decode(ImpastoEditingState.self, from: Data(message.utf8))
            else { return }
            controller.textInput.apply(state)
        case UInt32(IMPASTO_IOS_EVENT_SEMANTICS):
            guard activeLayer?.id == value, let controller,
                  let nodes = try? JSONDecoder().decode([ImpastoSemanticsNode].self, from: Data(message.utf8))
            else { return }
            controller.accessibilityBridge.apply(nodes)
        case UInt32(IMPASTO_IOS_EVENT_BACK_ENABLED):
            backEnabled = value != 0
        case UInt32(IMPASTO_IOS_EVENT_BACK_UNHANDLED):
            controller?.returnToNativeContainer()
        case UInt32(IMPASTO_IOS_EVENT_PLATFORM_VIEWS):
            guard activeLayer?.id == value,
                  let placements = try? JSONDecoder().decode([ImpastoPlatformViewPlacement].self, from: Data(message.utf8))
            else { return }
            platformViews.commit(placements)
        case UInt32(IMPASTO_IOS_EVENT_COMPOSITOR_LAYERS):
            guard activeLayer?.id == value, let h = handle,
                  let request = try? JSONDecoder().decode(ImpastoCompositorLayers.self, from: Data(message.utf8))
            else { return }
            let ptrs = platformViews.setLayerCount(request.count)
            guard !ptrs.isEmpty else { return }
            _ = ptrs.withUnsafeBufferPointer {
                impasto_ios_surface_compositor_layers(h, value, $0.baseAddress, $0.count)
            }
        case UInt32(IMPASTO_IOS_EVENT_COMPOSED_FRAME):
            guard activeLayer?.id == value, let h = handle,
                  let frame = try? JSONDecoder().decode(ImpastoComposedFrame.self, from: Data(message.utf8))
            else { return }
            let submitted = platformViews.commit(frame)
            impasto_ios_surface_compositor_finish(h, value, frame.serial, submitted)
        case UInt32(IMPASTO_IOS_EVENT_RESTORATION_CHANGED):
            onRestorationChanged?()
        default:
            break
        }
    }

    private func waitForPresentation(layerID: UInt64) {
        guard activeLayer?.id == layerID, activeLayer?.waitingForFrame == true,
              activeLayer?.submitted == false
        else { return }
        activeLayer?.submitted = true
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(300)) { [weak self] in
            self?.finishFirstFrame(layerID: layerID, result: .submitted)
        }
    }

    private func finishFirstFrame(layerID: UInt64, result: FirstFrame) {
        guard activeLayer?.id == layerID, activeLayer?.waitingForFrame == true else { return }
        activeLayer?.waitingForFrame = false
        os_signpost(.event, log: renderLog, name: "First Frame", "surface=%llu presented=%d", layerID, result == .presented ? 1 : 0)
        controller?.revealFrame()
        onFirstFrame?(result)
    }
}

private struct AttachedLayer {
    let id: UInt64
    let layer: CAMetalLayer
    var metrics: ViewMetrics
    var origin: CGPoint
    var keyboardBottom: CGFloat = 0
    var keyboardOcclusion = CGRect.zero
    var keyboardDurationMs: UInt32 = 0
    var keyboardCurve: Int32 = -1
    var waitingForFrame = true
    var submitted = false
}

private struct ViewMetrics: Equatable {
    let width: Float
    let height: Float
    let scale: Float
    let left: Float
    let top: Float
    let right: Float
    let bottom: Float

    @MainActor init?(_ view: MetalView) {
        let scale = Float(view.traitCollection.displayScale)
        let width = Float(view.bounds.width)
        let height = Float(view.bounds.height)
        guard width.isFinite, height.isFinite, scale.isFinite, scale > 0,
              (width * scale).isFinite, (height * scale).isFinite,
              width * scale > 1, height * scale > 1
        else { return nil }
        self.width = width
        self.height = height
        self.scale = scale
        let insets = view.safeAreaInsets
        left = Float(insets.left)
        top = Float(insets.top)
        right = Float(insets.right)
        bottom = Float(insets.bottom)
    }

    @MainActor func apply(to layer: CAMetalLayer) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer.contentsScale = CGFloat(scale)
        layer.drawableSize = CGSize(
            width: CGFloat((width * scale).rounded()),
            height: CGFloat((height * scale).rounded())
        )
        CATransaction.commit()
    }
}
