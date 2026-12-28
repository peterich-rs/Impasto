import { FrameNode, NodeController, UIContext } from '@kit.ArkUI';
import { ImpastoHost } from './ImpastoHost';
import { ImpastoPluginRegistry, PlatformViewPlacement } from './ImpastoOhosPlugin';

class PlatformViewNodeController extends NodeController {
  private placement: PlatformViewPlacement;
  private cachedNode: FrameNode | null = null;
  private host: ImpastoHost | undefined;

  constructor(placement: PlatformViewPlacement, host: ImpastoHost | undefined) {
    super();
    this.placement = placement;
    this.host = host;
  }

  update(placement: PlatformViewPlacement): void {
    this.placement = placement;
    const factory = ImpastoPluginRegistry.findViewFactory(placement.kind);
    if (this.cachedNode !== null && factory?.updateNode !== undefined) {
      factory.updateNode(this.cachedNode, placement);
    }
  }

  makeNode(uiContext: UIContext): FrameNode | null {
    if (this.cachedNode !== null) {
      return this.cachedNode;
    }
    const factory = ImpastoPluginRegistry.findViewFactory(this.placement.kind);
    if (factory === undefined) {
      return null;
    }
    this.cachedNode = factory.createNode(uiContext, this.placement.id, this.placement);
    if (this.cachedNode !== null) {
      this.host?.registerPlatformViewNode(this.placement.id, this.cachedNode);
    }
    return this.cachedNode;
  }

  aboutToDisappear(): void {
    this.host?.unregisterPlatformViewNode(this.placement.id);
    const factory = ImpastoPluginRegistry.findViewFactory(this.placement.kind);
    if (factory?.disposeNode !== undefined) {
      factory.disposeNode(this.placement.id);
    }
    this.cachedNode = null;
  }
}

@Component
export struct ImpastoView {
  host: ImpastoHost | undefined = undefined;
  @State private placements: PlatformViewPlacement[] = [];
  private controllers: Map<string, PlatformViewNodeController> = new Map();

  aboutToAppear(): void {
    if (this.host !== undefined) {
      this.host.setPlatformViewsListener((next: PlatformViewPlacement[]) => {
        this.syncControllers(next);
        this.placements = next;
      });
    }
  }

  aboutToDisappear(): void {
    if (this.host !== undefined) {
      this.host.setPlatformViewsListener(null);
    }
    this.controllers.clear();
  }

  private syncControllers(next: PlatformViewPlacement[]): void {
    const activeIds: Set<string> = new Set();
    for (const item of next) {
      activeIds.add(item.id);
      const existing = this.controllers.get(item.id);
      if (existing !== undefined) {
        existing.update(item);
      } else {
        this.controllers.set(item.id, new PlatformViewNodeController(item, this.host));
      }
    }
    const stale: string[] = [];
    this.controllers.forEach((_ctrl: PlatformViewNodeController, id: string) => {
      if (!activeIds.has(id)) {
        stale.push(id);
      }
    });
    for (const id of stale) {
      this.controllers.delete(id);
    }
  }

  build() {
    Stack({ alignContent: Alignment.TopStart }) {
      XComponent({
        id: this.host?.xcomponentId ?? 'impasto_surface_0',
        type: XComponentType.SURFACE,
        libraryname: this.host?.libraryName ?? 'impasto',
      })
        .width('100%')
        .height('100%')
        .focusable(true)
        .onLoad(() => {
          this.host?.bindXComponent();
        })

      ForEach(
        this.placements,
        (slot: PlatformViewPlacement) => {
          NodeContainer(this.controllers.get(slot.id))
            .position({ x: slot.rect[0] ?? 0, y: slot.rect[1] ?? 0 })
            .width(Math.max(0, slot.rect[2] ?? 0))
            .height(Math.max(0, slot.rect[3] ?? 0))
            .hitTestBehavior(slot.interactive ? HitTestMode.Default : HitTestMode.None)
        },
        (slot: PlatformViewPlacement) => slot.id
      )
    }
    .width('100%')
    .height('100%')
  }
}
