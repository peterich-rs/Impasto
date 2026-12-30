import type { common, Configuration } from '@kit.AbilityKit';
import { ConfigurationConstant } from '@kit.AbilityKit';
import { display, window } from '@kit.ArkUI';
import type { BusinessError } from '@kit.BasicServicesKit';
import type {
  ImpastoDisplayFeaturePayload,
  ImpastoMetricsPayload,
  ImpastoSettingsPayload,
  ImpastoWindowCallbacks,
} from './NativeBridge';
import { ImpastoNativeBridge } from './NativeBridge';
import {
  ImpastoPluginHostContext,
  PlatformViewFactory,
} from './ImpastoOhosPlugin';
import type { ImpastoRuntime } from './ImpastoRuntime';
import { ImpastoSurface, ImpastoSurfaceOptions } from './ImpastoSurface';

export enum ImpastoWindowLifecycle {
  Hidden = 'hidden',
  Inactive = 'inactive',
  Resumed = 'resumed',
}

export interface ImpastoWindowOptions {
  immersiveFullScreen?: boolean;
}

export class ImpastoWindow implements ImpastoPluginHostContext {
  readonly runtime: ImpastoRuntime;
  readonly abilityContext: common.UIAbilityContext;
  private handle: bigint;
  private mainWindow: window.Window | null = null;
  private readonly surfaces: Set<ImpastoSurface> = new Set();
  private readonly immersiveFullScreen: boolean;
  private backEnabled: boolean = false;
  private currentLifecycle: ImpastoWindowLifecycle = ImpastoWindowLifecycle.Hidden;
  private widthPx: number = 0;
  private heightPx: number = 0;
  private density: number = 3.0;
  private padLeft: number = 0;
  private padTop: number = 0;
  private padRight: number = 0;
  private padBottom: number = 0;
  private imeBottom: number = 0;

  constructor(
    runtime: ImpastoRuntime,
    abilityContext: common.UIAbilityContext,
    options?: ImpastoWindowOptions
  ) {
    this.runtime = runtime;
    this.abilityContext = abilityContext;
    this.immersiveFullScreen = options?.immersiveFullScreen ?? true;

    const settings = ImpastoWindow.readSettings(abilityContext.config);
    const callbacks: ImpastoWindowCallbacks = {
      setBackEnabled: (enabled: boolean) => {
        this.backEnabled = enabled;
      },
      dispatchBackFallback: () => {
        this.abilityContext.moveAbilityToBackground().catch((err: BusinessError) => {
          if (err?.code === 16000061) {
            this.abilityContext.terminateSelf().catch(() => {});
          }
        });
      },
      dispatchNativeRequest: (id: bigint, operation: string, payload: string) => {
        this.handleNativeRequest(id, operation, payload);
      },
    };
    this.handle = ImpastoNativeBridge.createWindow(runtime.nativeHandle, settings, callbacks);
    if (this.handle === 0n) {
      throw new Error('ImpastoNativeBridge.createWindow returned 0');
    }
  }

  get nativeHandle(): bigint {
    return this.handle;
  }

  get lifecycle(): ImpastoWindowLifecycle {
    return this.currentLifecycle;
  }

  get isBackEnabled(): boolean {
    return this.backEnabled;
  }

  get windowDensity(): number {
    return this.density;
  }

  createSurface(options?: ImpastoSurfaceOptions): ImpastoSurface {
    if (this.handle === 0n) {
      throw new Error('ImpastoWindow is closed');
    }
    const surface = new ImpastoSurface(this, options);
    this.surfaces.add(surface);
    if (this.widthPx > 0 && this.heightPx > 0) {
      surface._onWindowMetricsUpdated(this.buildWindowMetrics());
    }
    return surface;
  }

  attachWindow(win: window.Window): void {
    this.mainWindow = win;
    if (this.immersiveFullScreen) {
      try {
        win.setWindowLayoutFullScreen(true).catch(() => {});
      } catch {
        // Ignore if window does not allow immersive full-screen.
      }
    }
    this.refreshDisplay();
    this.refreshWindowMetrics(win);

    win.on('windowSizeChange', (size: window.Size) => {
      this.widthPx = size.width;
      this.heightPx = size.height;
      this.dispatchMetricsToSurfaces();
    });
    win.on('avoidAreaChange', (event: window.AvoidAreaOptions) => {
      this.applyAvoidArea(event.type, event.area);
      this.dispatchMetricsToSurfaces();
    });
    win.on('keyboardHeightChange', (height: number) => {
      this.imeBottom = Math.max(0, Math.round(height));
      this.dispatchMetricsToSurfaces();
    });
    win.on('windowEvent', (event: window.WindowEventType) => {
      if (this.handle === 0n) {
        return;
      }
      if (event === window.WindowEventType.WINDOW_ACTIVE) {
        this.setFocus(true);
      } else if (event === window.WindowEventType.WINDOW_INACTIVE) {
        this.setFocus(false);
      }
    });
  }

  setLifecycle(state: ImpastoWindowLifecycle): void {
    this.currentLifecycle = state;
    if (state === ImpastoWindowLifecycle.Resumed) {
      this.runtime._setActiveWindow(this);
    }
    if (this.handle !== 0n) {
      ImpastoNativeBridge.windowLifecycle(this.handle, state);
    }
  }

  setFocus(focused: boolean): void {
    if (focused) {
      this.runtime._setActiveWindow(this);
    }
    if (this.handle !== 0n) {
      ImpastoNativeBridge.windowFocus(this.handle, focused);
    }
  }

  setPowerSource(externalPower: boolean): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.windowPowerSource(this.handle, externalPower);
    }
  }

  openUrl(url: string): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.windowOpenUrl(this.handle, url);
    }
  }

  onConfigurationUpdate(config: Configuration): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.windowSettings(this.handle, ImpastoWindow.readSettings(config));
    }
  }

  onBackPress(): boolean {
    if (this.handle === 0n) {
      return false;
    }
    if (this.backEnabled || this.imeBottom > 0) {
      return ImpastoNativeBridge.windowBack(this.handle);
    }
    return false;
  }

  onBackGesture(phase: number, value: number): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.windowBackGesture(this.handle, phase, value);
  }

  setSystemBars(statusBar: boolean, navBar: boolean): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.windowSystemBars(this.handle, statusBar, navBar);
  }

  setKeepScreenOn(keepOn: boolean): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.windowKeepScreenOn(this.handle, keepOn);
  }

  close(): void {
    if (this.handle === 0n) {
      return;
    }
    for (const surface of Array.from(this.surfaces)) {
      surface.close();
    }
    this.surfaces.clear();
    const handle = this.handle;
    this.handle = 0n;
    this.mainWindow = null;
    this.runtime._unregisterWindow(this);
    ImpastoNativeBridge.closeWindow(handle);
  }

  // ---- ImpastoPluginHostContext ----

  emitEvent(topic: string, payload: string): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.windowPlatformEvent(this.handle, topic, payload);
  }

  supportsHardwareTextures(): boolean {
    const surface = this.primarySurface();
    return surface !== undefined ? surface.supportsHardwareTextures() : false;
  }

  publishExternalTexture(
    name: string,
    width: number,
    height: number,
    bytes: ArrayBuffer | Uint8Array | null,
    transformBits: number = 0,
    aspect: number = 1.0
  ): void {
    this.primarySurface()?.publishExternalTexture(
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
    const surface = this.primarySurface();
    if (surface === undefined) {
      return false;
    }
    return surface.publishHardwareTexture(
      name,
      nativeBufferPtr,
      fenceFd,
      width,
      height,
      transformBits,
      aspect
    );
  }

  registerPlatformViewFactory(factory: PlatformViewFactory): void {
    this.runtime.registerPlatformViewFactory(factory);
  }

  // ---- Internal helpers ----

  _unregisterSurface(surface: ImpastoSurface): void {
    this.surfaces.delete(surface);
  }

  _currentWindowMetrics(): ImpastoMetricsPayload | null {
    if (this.widthPx <= 0 || this.heightPx <= 0) {
      return null;
    }
    return this.buildWindowMetrics();
  }

  private primarySurface(): ImpastoSurface | undefined {
    for (const surface of this.surfaces) {
      return surface;
    }
    return undefined;
  }

  private handleNativeRequest(id: bigint, operation: string, payload: string): void {
    const plugin = this.runtime.findPlugin(operation);
    if (plugin === undefined) {
      if (this.handle !== 0n) {
        ImpastoNativeBridge.windowPlatformResult(
          this.handle,
          id,
          null,
          'unsupported_operation:' + operation
        );
      }
      return;
    }
    plugin
      .handleRequest(operation, payload, this)
      .then((result: string | null) => {
        if (this.handle !== 0n) {
          ImpastoNativeBridge.windowPlatformResult(this.handle, id, result, null);
        }
      })
      .catch((err: Error) => {
        if (this.handle !== 0n) {
          ImpastoNativeBridge.windowPlatformResult(
            this.handle,
            id,
            null,
            err?.message ?? String(err)
          );
        }
      });
  }

  private refreshDisplay(): void {
    try {
      const def = display.getDefaultDisplaySync();
      if (def.densityPixels > 0) {
        this.density = def.densityPixels;
      }
      let windowId: number | undefined = undefined;
      if (this.mainWindow !== null) {
        try {
          windowId = this.mainWindow.getWindowProperties().id;
        } catch {
          windowId = undefined;
        }
      }
      const supportedRates: number[] | undefined = def.supportedRefreshRates;
      const features: ImpastoDisplayFeaturePayload[] = [];
      if (this.handle !== 0n) {
        ImpastoNativeBridge.windowDisplay(this.handle, {
          displayId: def.id,
          refreshRate: def.refreshRate,
          density: this.density,
          features: features,
          windowId: windowId,
          supportedRefreshRates: supportedRates,
        });
      }
    } catch {
      // Keep default density when display query is unavailable.
    }
  }

  private refreshWindowMetrics(win: window.Window): void {
    try {
      const props = win.getWindowProperties();
      this.widthPx = props.windowRect.width;
      this.heightPx = props.windowRect.height;
      this.applyAvoidArea(
        window.AvoidAreaType.TYPE_SYSTEM,
        win.getWindowAvoidArea(window.AvoidAreaType.TYPE_SYSTEM)
      );
      this.applyAvoidArea(
        window.AvoidAreaType.TYPE_NAVIGATION_INDICATOR,
        win.getWindowAvoidArea(window.AvoidAreaType.TYPE_NAVIGATION_INDICATOR)
      );
      this.applyAvoidArea(
        window.AvoidAreaType.TYPE_KEYBOARD,
        win.getWindowAvoidArea(window.AvoidAreaType.TYPE_KEYBOARD)
      );
    } catch {
      // Metrics will be populated on subsequent windowSizeChange callbacks.
    }
    this.dispatchMetricsToSurfaces();
  }

  private applyAvoidArea(type: window.AvoidAreaType, area: window.AvoidArea): void {
    if (type === window.AvoidAreaType.TYPE_SYSTEM) {
      this.padTop = Math.max(this.padTop, area.topRect.height);
      this.padLeft = Math.max(this.padLeft, area.leftRect.width);
      this.padRight = Math.max(this.padRight, area.rightRect.width);
    } else if (type === window.AvoidAreaType.TYPE_NAVIGATION_INDICATOR) {
      this.padBottom = Math.max(this.padBottom, area.bottomRect.height);
    } else if (type === window.AvoidAreaType.TYPE_KEYBOARD) {
      this.imeBottom = Math.max(0, area.bottomRect.height);
    }
  }

  private buildWindowMetrics(): ImpastoMetricsPayload {
    return {
      x: 0,
      y: 0,
      width: this.widthPx,
      height: this.heightPx,
      density: this.density,
      padLeft: this.padLeft,
      padTop: this.padTop,
      padRight: this.padRight,
      padBottom: this.padBottom,
      imeLeft: 0,
      imeTop: 0,
      imeRight: 0,
      imeBottom: this.imeBottom,
      gestureLeft: 0,
      gestureTop: 0,
      gestureRight: 0,
      gestureBottom: this.padBottom,
    };
  }

  private dispatchMetricsToSurfaces(): void {
    if (this.widthPx <= 0 || this.heightPx <= 0) {
      return;
    }
    const windowMetrics = this.buildWindowMetrics();
    for (const surface of this.surfaces) {
      surface._onWindowMetricsUpdated(windowMetrics);
    }
  }

  private static readSettings(config: Configuration): ImpastoSettingsPayload {
    const dark = config.colorMode === ConfigurationConstant.ColorMode.COLOR_MODE_DARK;
    const textScale =
      config.fontSizeScale !== undefined && config.fontSizeScale > 0 ? config.fontSizeScale : 1.0;
    const boldText = config.fontWeightScale !== undefined && config.fontWeightScale > 1.05;
    return {
      locale: config.language ?? 'zh-CN',
      textScale: textScale,
      dark: dark,
      reduceMotion: false,
      boldText: boldText,
      highContrast: false,
    };
  }
}
