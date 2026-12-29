import { FrameNode, NodeController, UIContext } from '@kit.ArkUI';
import { PlatformViewPlacement } from './ImpastoOhosPlugin';
import { ImpastoSurface } from './ImpastoSurface';

let nextFallbackViewOrdinal: number = 1;

class PlatformViewNodeController extends NodeController {
  private placement: PlatformViewPlacement;
  private cachedNode: FrameNode | null = null;
  private surface: ImpastoSurface | undefined;

  constructor(placement: PlatformViewPlacement, surface: ImpastoSurface | undefined) {
    super();
    this.placement = placement;
    this.surface = surface;
  }

  update(placement: PlatformViewPlacement): void {
    this.placement = placement;
    const factory = this.surface?.findPlatformViewFactory(placement.kind);
    if (this.cachedNode !== null && factory?.updateNode !== undefined) {
      factory.updateNode(this.cachedNode, placement);
    }
  }

  makeNode(uiContext: UIContext): FrameNode | null {
    if (this.cachedNode !== null) {
      return this.cachedNode;
    }
    const factory = this.surface?.findPlatformViewFactory(this.placement.kind);
    if (factory === undefined) {
      return null;
    }
    this.cachedNode = factory.createNode(uiContext, this.placement.id, this.placement);
    if (this.cachedNode !== null) {
      this.surface?.registerPlatformViewNode(this.placement.id, this.cachedNode);
    }
    return this.cachedNode;
  }

  aboutToDisappear(): void {
    this.surface?.unregisterPlatformViewNode(this.placement.id);
    const factory = this.surface?.findPlatformViewFactory(this.placement.kind);
    if (factory?.disposeNode !== undefined) {
      factory.disposeNode(this.placement.id);
    }
    this.cachedNode = null;
  }
}

@Component
export struct ImpastoView {
  surface: ImpastoSurface | undefined = undefined;
  @State private placements: PlatformViewPlacement[] = [];
  private controllers: Map<string, PlatformViewNodeController> = new Map();
  private readonly fallbackXComponentId: string =
    'impasto_unbound_surface_' + nextFallbackViewOrdinal++;

  aboutToAppear(): void {
    if (this.surface !== undefined) {
      this.surface.setPlatformViewsListener((next: PlatformViewPlacement[]) => {
        this.syncControllers(next);
        this.placements = next;
      });
    }
  }

  aboutToDisappear(): void {
    if (this.surface !== undefined) {
      this.surface.setPlatformViewsListener(null);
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
        this.controllers.set(item.id, new PlatformViewNodeController(item, this.surface));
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
        id: this.surface?.xcomponentId ?? this.fallbackXComponentId,
        type: XComponentType.SURFACE,
        libraryname: this.surface?.libraryName ?? 'impasto',
      })
        .width('100%')
        .height('100%')
        .focusable(true)
        .onLoad(() => {
          this.surface?.attachXComponent();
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
    .onAreaChange((_oldValue: Area, newValue: Area) => {
      if (this.surface === undefined) {
        return;
      }
      const density = this.surface.window.windowDensity;
      const w = typeof newValue.width === 'number' ? newValue.width * density : 0;
      const h = typeof newValue.height === 'number' ? newValue.height * density : 0;
      const gx = typeof newValue.globalPosition.x === 'number' ? newValue.globalPosition.x * density : 0;
      const gy = typeof newValue.globalPosition.y === 'number' ? newValue.globalPosition.y * density : 0;
      if (w > 0 && h > 0) {
        this.surface.updateLocalBounds(gx, gy, w, h);
      }
    })
  }
}
