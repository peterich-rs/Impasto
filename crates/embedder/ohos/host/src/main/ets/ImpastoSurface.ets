import { hilog } from '@kit.PerformanceAnalysisKit';
import type {
  ImpastoMetricsPayload,
  ImpastoSurfaceCallbacks,
  ImpastoSurfaceConfig,
} from './NativeBridge';
import { ImpastoNativeBridge } from './NativeBridge';
import { PlatformViewFactory, PlatformViewPlacement } from './ImpastoOhosPlugin';
import type {
  ImpastoRuntime,
  ImpastoScriptContext,
  ImpastoSnapshotTier,
  SharedStateGroup,
} from './ImpastoRuntime';
import type { ImpastoWindow } from './ImpastoWindow';

const LOG_DOMAIN: number = 0xD001;
const LOG_TAG: string = 'ImpastoSurface';

let nextSurfaceOrdinal: number = 1;

export type PlatformViewsListener = (placements: PlatformViewPlacement[]) => void;

export interface ImpastoSurfaceOptions {
  xcomponentId?: string;
  libraryName?: string;
  x?: number;
  y?: number;
  width?: number;
  height?: number;
  density?: number;
  backdropArgb?: number;
  sharedStateGroup?: SharedStateGroup;
  restoredState?: string;
}

export class ImpastoSurface {
  readonly window: ImpastoWindow;
  readonly runtime: ImpastoRuntime;
  readonly xcomponentId: string;
  readonly libraryName: string;

  private handle: bigint;
  private attachedScript: ImpastoScriptContext | null = null;
  private platformViewsListener: PlatformViewsListener | null = null;
  private readonly viewFactories: Map<string, PlatformViewFactory> = new Map();
  private localX: number | null = null;
  private localY: number | null = null;
  private localWidth: number | null = null;
  private localHeight: number | null = null;
  private devPort: number = 0;

  constructor(window: ImpastoWindow, options?: ImpastoSurfaceOptions) {
    this.window = window;
    this.runtime = window.runtime;
    this.xcomponentId = options?.xcomponentId ?? ('impasto_surface_' + nextSurfaceOrdinal++);
    this.libraryName = options?.libraryName ?? 'impasto';

    const config: ImpastoSurfaceConfig = {
      x: options?.x,
      y: options?.y,
      width: options?.width,
      height: options?.height,
      density: options?.density ?? window.windowDensity,
      backdropArgb: options?.backdropArgb,
      sharedStateGroup: options?.sharedStateGroup?.nativeHandle,
      restoredState: options?.restoredState,
      xcomponentId: this.xcomponentId,
    };
    const callbacks: ImpastoSurfaceCallbacks = {
      onFirstFrameSubmitted: (surfaceId: bigint) => {
        hilog.info(LOG_DOMAIN, LOG_TAG, 'Impasto first frame submitted: %{public}s', surfaceId.toString());
      },
      finishHost: () => {
        this.window.abilityContext.terminateSelf().catch(() => {});
      },
      placePlatformViews: (_surfaceId: bigint, placementsJson: string) => {
        if (this.platformViewsListener === null) {
          return;
        }
        try {
          const parsed = JSON.parse(placementsJson) as PlatformViewPlacement[];
          this.platformViewsListener(parsed);
        } catch {
          this.platformViewsListener([]);
        }
      },
    };
    this.handle = ImpastoNativeBridge.createSurface(window.nativeHandle, config, callbacks);
    if (this.handle === 0n) {
      throw new Error('ImpastoNativeBridge.createSurface returned 0');
    }
  }

  get nativeHandle(): bigint {
    return this.handle;
  }

  get currentScript(): ImpastoScriptContext | null {
    return this.attachedScript;
  }

  get snapshotTier(): ImpastoSnapshotTier {
    if (this.handle === 0n) {
      return 0 as ImpastoSnapshotTier;
    }
    return ImpastoNativeBridge.surfaceSnapshotTier(this.handle) as ImpastoSnapshotTier;
  }

  setPlatformViewsListener(listener: PlatformViewsListener | null): void {
    this.platformViewsListener = listener;
  }

  registerPlatformViewFactory(factory: PlatformViewFactory): void {
    this.viewFactories.set(factory.kind, factory);
  }

  findPlatformViewFactory(kind: string): PlatformViewFactory | undefined {
    return this.viewFactories.get(kind) ?? this.runtime.findPlatformViewFactory(kind);
  }

  attachXComponent(id?: string): boolean {
    if (this.handle === 0n) {
      return false;
    }
    const ok = ImpastoNativeBridge.surfaceAttachXComponent(this.handle, id ?? this.xcomponentId);
    if (ok) {
      this.pushCurrentMetrics();
    }
    return ok;
  }

  attachSurfaceHolder(frameNode: Object): boolean {
    if (this.handle === 0n) {
      return false;
    }
    const ok = ImpastoNativeBridge.surfaceAttachSurfaceHolder(this.handle, frameNode);
    if (ok) {
      this.pushCurrentMetrics();
    }
    return ok;
  }

  attachScript(context: ImpastoScriptContext, restoreFromSurfaceState: boolean = true): bigint {
    if (this.handle === 0n || context.nativeHandle === 0n) {
      return 0n;
    }
    const generation = ImpastoNativeBridge.surfaceAttachScript(
      this.handle,
      context.nativeHandle,
      restoreFromSurfaceState
    );
    if (generation !== 0n) {
      this.attachedScript = context;
    }
    return generation;
  }

  detachScript(keepSnapshot: boolean = true): ImpastoScriptContext | null {
    if (this.handle === 0n) {
      return null;
    }
    const detached = ImpastoNativeBridge.surfaceDetachScript(this.handle, keepSnapshot);
    const previous = this.attachedScript;
    this.attachedScript = null;
    return detached ? previous : null;
  }

  evictScript(keepSnapshot: boolean = true): void {
    if (this.handle === 0n) {
      return;
    }
    ImpastoNativeBridge.surfaceEvictScript(this.handle, keepSnapshot);
    const evicted = this.attachedScript;
    this.attachedScript = null;
    evicted?.close();
  }

  exportState(): string | null {
    if (this.handle === 0n) {
      return null;
    }
    return ImpastoNativeBridge.surfaceExportState(this.handle);
  }

  importState(snapshot: string | null): void {
    if (this.handle === 0n) {
      return;
    }
    ImpastoNativeBridge.surfaceImportState(this.handle, snapshot);
  }

  updateMetrics(metrics: ImpastoMetricsPayload): void {
    if (this.handle === 0n) {
      return;
    }
    ImpastoNativeBridge.surfaceUpdateMetrics(this.handle, metrics);
  }

  updateLocalBounds(xPx: number, yPx: number, widthPx: number, heightPx: number): void {
    if (widthPx <= 0 || heightPx <= 0) {
      return;
    }
    this.localX = Math.round(xPx);
    this.localY = Math.round(yPx);
    this.localWidth = Math.round(widthPx);
    this.localHeight = Math.round(heightPx);
    this.pushCurrentMetrics();
  }

  requestFocus(): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.surfaceRequestFocus(this.handle);
    }
  }

  invalidate(): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.surfaceInvalidate(this.handle);
    }
  }

  registerPlatformViewNode(id: string, frameNode: Object): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.surfaceRegisterPlatformViewNode(this.handle, id, frameNode);
  }

  unregisterPlatformViewNode(id: string): void {
    if (this.handle === 0n) {
      return;
    }
    ImpastoNativeBridge.surfaceUnregisterPlatformViewNode(this.handle, id);
  }

  supportsHardwareTextures(): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.surfaceSupportsHardwareTextures(this.handle);
  }

  publishExternalTexture(
    name: string,
    width: number,
    height: number,
    bytes: ArrayBuffer | Uint8Array | null,
    transformBits: number = 0,
    aspect: number = 1.0
  ): void {
    if (this.handle === 0n) {
      return;
    }
    ImpastoNativeBridge.surfacePublishExternalTexture(
      this.handle,
      name,
      width,
      height,
      bytes,
      transformBits,
      aspect
    );
  }

  publishHardwareTexture(
    name: string,
    nativeBufferPtr: bigint,
    fenceFd: number,
    width: number,
    height: number,
    transformBits: number = 0,
    aspect: number = 1.0
  ): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.surfacePublishHardwareTexture(
      this.handle,
      name,
      nativeBufferPtr,
      fenceFd,
      width,
      height,
      transformBits,
      aspect
    );
  }

  setTextureGeometry(name: string, transformBits: number, aspect: number): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.surfaceTextureGeometry(this.handle, name, transformBits, aspect);
    }
  }

  notifyTextureRejected(): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.surfaceTextureRejected(this.handle);
    }
  }

  setSemanticsEnabled(enabled: boolean, autofill: boolean): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.surfaceSemanticsEnabled(this.handle, enabled, autofill);
    }
  }

  sendContextAction(kind: number, text?: string): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.surfaceContextAction(this.handle, kind, text);
    }
  }

  startDevelopment(packageName: string): number {
    if (this.handle === 0n) {
      return 0;
    }
    this.devPort = ImpastoNativeBridge.startDevelopment(this.handle, packageName);
    if (this.devPort > 0) {
      hilog.info(LOG_DOMAIN, LOG_TAG, 'IMPASTO_DEV_PORT=%{public}d', this.devPort);
    }
    return this.devPort;
  }

  stopDevelopment(): void {
    if (this.handle !== 0n && this.devPort > 0) {
      ImpastoNativeBridge.stopDevelopment(this.handle);
      this.devPort = 0;
    }
  }

  close(): void {
    if (this.handle === 0n) {
      return;
    }
    this.stopDevelopment();
    const handle = this.handle;
    this.handle = 0n;
    this.attachedScript = null;
    this.platformViewsListener = null;
    this.viewFactories.clear();
    this.window._unregisterSurface(this);
    ImpastoNativeBridge.closeSurface(handle);
  }

  // ---- Internal ----

  _onWindowMetricsUpdated(windowMetrics: ImpastoMetricsPayload): void {
    if (this.handle === 0n) {
      return;
    }
    const payload: ImpastoMetricsPayload = {
      x: this.localX ?? windowMetrics.x ?? 0,
      y: this.localY ?? windowMetrics.y ?? 0,
      width: this.localWidth ?? windowMetrics.width,
      height: this.localHeight ?? windowMetrics.height,
      density: windowMetrics.density,
      padLeft: windowMetrics.padLeft,
      padTop: windowMetrics.padTop,
      padRight: windowMetrics.padRight,
      padBottom: windowMetrics.padBottom,
      imeLeft: windowMetrics.imeLeft,
      imeTop: windowMetrics.imeTop,
      imeRight: windowMetrics.imeRight,
      imeBottom: windowMetrics.imeBottom,
      gestureLeft: windowMetrics.gestureLeft,
      gestureTop: windowMetrics.gestureTop,
      gestureRight: windowMetrics.gestureRight,
      gestureBottom: windowMetrics.gestureBottom,
    };
    ImpastoNativeBridge.surfaceUpdateMetrics(this.handle, payload);
  }

  private pushCurrentMetrics(): void {
    const windowMetrics = this.window._currentWindowMetrics();
    if (windowMetrics !== null) {
      this._onWindowMetricsUpdated(windowMetrics);
    } else if (this.localWidth !== null && this.localHeight !== null && this.handle !== 0n) {
      ImpastoNativeBridge.surfaceUpdateMetrics(this.handle, {
        x: this.localX ?? 0,
        y: this.localY ?? 0,
        width: this.localWidth,
        height: this.localHeight,
        density: this.window.windowDensity,
        padLeft: 0,
        padTop: 0,
        padRight: 0,
        padBottom: 0,
        imeLeft: 0,
        imeTop: 0,
        imeRight: 0,
        imeBottom: 0,
        gestureLeft: 0,
        gestureTop: 0,
        gestureRight: 0,
        gestureBottom: 0,
      });
    }
  }
}
