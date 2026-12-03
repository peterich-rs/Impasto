import AppKit
import Metal
import QuartzCore

@main @MainActor
struct CompositionTest {
  static func main() throws {
    _ = NSApplication.shared
    let size = CGRect(x: 0, y: 0, width: 240, height: 200)
    let window = NSWindow(contentRect: size, styleMask: [.titled], backing: .buffered, defer: false)
    let rootView = NSView(frame: size)
    let root = CAMetalLayer()
    guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else {
      throw NSError(domain: "Metal unavailable", code: 1)
    }
    root.device = device
    root.pixelFormat = .bgra8Unorm
    rootView.wantsLayer = true
    rootView.layer = root
    root.drawableSize = size.size
    window.contentView = rootView
    window.makeKeyAndOrderFront(nil)
    defer { window.orderOut(nil) }
    let host = ImpastoPlatformViews()
    host.attach(to: rootView)
    defer { host.detach() }
    let field = NSTextField(string: "Native text")
    let button = NSButton(title: "Native button", target: nil, action: nil)
    precondition(host.register("field") { _ in field })
    precondition(host.register("button") { _ in button })
    guard let overlays = host.layers(count: 2), let container = rootView.subviews.first else {
      throw NSError(domain: "Overlay allocation", code: 2)
    }

    func placement(_ id: UInt64, _ kind: String, _ x: CGFloat, _ y: CGFloat, covered: Bool)
      -> ImpastoPlatformViewPlacement
    {
      let rect = ImpastoPlatformRect(x: x, y: y, w: 100, h: 70)
      let matrix: [CGFloat] = [1, 0, 0, 1, x, y]
      let occluder = ImpastoPlatformRect(x: x + 30, y: y + 10, w: 25, h: 30)
      return ImpastoPlatformViewPlacement(
        id: id, kind: kind, rect: rect, clip: rect,
        geometry: ImpastoPlatformGeometry(
          width: 100, height: 70, transform: matrix, opacity: 1,
          clips: [
            ImpastoPlatformClip(width: 100, height: 70, radius: 9, transform: matrix, path: nil)
          ]),
        occluders: covered ? [occluder] : [],
        inputOccluders: covered ? [occluder] : [],
        interactive: true)
    }

    for step in 0..<3 {
      let y = CGFloat(50 - step * 10)
      let placements = [
        placement(1, "field", 15, y, covered: true),
        placement(2, "button", 85, y + 20, covered: false),
      ]
      let colors = [
        MTLClearColorMake(0, 0, 0, 1), MTLClearColorMake(0.5, 0, 0, 0.5),
        MTLClearColorMake(0, 0, 0, 0),
      ]
      var frames: [any CAMetalDrawable] = []
      for (layer, color) in zip([root] + overlays, colors) {
        guard let drawable = layer.nextDrawable(), let buffer = queue.makeCommandBuffer() else {
          throw NSError(domain: "Acquire", code: 3)
        }
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = drawable.texture
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].storeAction = .store
        pass.colorAttachments[0].clearColor = color
        buffer.makeRenderCommandEncoder(descriptor: pass)?.endEncoding()
        buffer.commit()
        buffer.waitUntilScheduled()
        frames.append(drawable)
      }
      let addresses = frames.map {
        UInt64(UInt(bitPattern: Unmanaged.passUnretained($0 as AnyObject).toOpaque()))
      }
      let frame = ImpastoComposedFrame(
        serial: UInt64(step + 1), drawables: addresses, views: placements, resets: false)
      precondition(host.commit(frame))
      precondition(!host.commit(frame), "A repeated serial must be rejected")
      let wrappers = container.subviews
      precondition(wrappers.count == 2 && overlays[0].superlayer === container.layer)
      precondition(
        wrappers[0].layer!.zPosition < overlays[0].zPosition
          && overlays[0].zPosition < wrappers[1].layer!.zPosition)
      precondition(
        host.accessibilityView(for: 1) === field && host.accessibilityView(for: 2) === button)
      let covered = rootView.convert(NSPoint(x: 50, y: y + 25), from: container)
      precondition(
        container.hitTest(covered) == nil, "An obscured native input intercepted the scene")
      let hit = container.hitTest(rootView.convert(NSPoint(x: 25, y: y + 20), from: container))
      precondition(
        hit === field || hit?.isDescendant(of: field) == true,
        "Visible input did not accept pointer")
      RunLoop.current.run(until: Date().addingTimeInterval(0.02))
      withExtendedLifetime(frames) {}
    }
    precondition(window.makeFirstResponder(field))
    precondition(window.makeFirstResponder(button))
    print(
      "Presented three AppKit transactions and verified overlay order, scroll-relative hits, native accessibility and focus."
    )
  }
}
