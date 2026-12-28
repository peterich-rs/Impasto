import type { common, Configuration, Want } from '@kit.AbilityKit';
import { ConfigurationConstant } from '@kit.AbilityKit';
import { display, window } from '@kit.ArkUI';
import type { BusinessError } from '@kit.BasicServicesKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import type {
  ImpastoAttachConfig,
  ImpastoDisplayFeaturePayload,
  ImpastoHostCallbacks,
  ImpastoMetricsPayload,
  ImpastoSettingsPayload,
} from 'libimpasto.so';
import { ImpastoNativeBridge } from './NativeBridge';
import {
  ImpastoOhosPlugin,
  ImpastoPluginHostContext,
  ImpastoPluginRegistry,
  PlatformViewFactory,
  PlatformViewPlacement,
} from './ImpastoOhosPlugin';

const LOG_DOMAIN: number = 0xD001;
const LOG_TAG: string = 'ImpastoHost';

export interface ImpastoHostOptions {
  xcomponentId?: string;
  renderer?: 'auto' | 'vulkan' | 'gles';
  script?: string;
  libraryName?: string;
}

export type PlatformViewsListener = (placements: PlatformViewPlacement[]) => void;

export class ImpastoHost implements ImpastoPluginHostContext {
  readonly abilityContext: common.UIAbilityContext;
  readonly xcomponentId: string;
  readonly libraryName: string;

  private handle: bigint = 0n;
  private windowSessionId: bigint = 0n;
  private mainWindow: window.Window | null = null;
  private backEnabled: boolean = false;
  private widthPx: number = 0;
  private heightPx: number = 0;
  private density: number = 3.0;
  private padLeft: number = 0;
  private padTop: number = 0;
  private padRight: number = 0;
  private padBottom: number = 0;
  private imeBottom: number = 0;
  private platformViewsListener: PlatformViewsListener | null = null;
  private attachedPlugins: ImpastoOhosPlugin[] = [];
  private devPort: number = 0;

  constructor(context: common.UIAbilityContext, options?: ImpastoHostOptions) {
    this.abilityContext = context;
    this.xcomponentId = options?.xcomponentId ?? 'impasto_surface_0';
    this.libraryName = options?.libraryName ?? 'impasto';
  }

  get nativeHandle(): bigint {
    return this.handle;
  }

  get isBackEnabled(): boolean {
    return this.backEnabled;
  }

  setPlatformViewsListener(listener: PlatformViewsListener | null): void {
    this.platformViewsListener = listener;
  }

  start(want?: Want, options?: ImpastoHostOptions): void {
    if (this.handle !== 0n) {
      return;
    }
    this.windowSessionId = ImpastoNativeBridge.createWindowSession();
    const settings = this.readSettings(this.abilityContext.config);
    const launchUrl = this.extractLaunchUrl(want);
    const devToken = this.extractWantString(want, 'impastoDevToken');
    const devVerbose = this.extractWantString(want, 'impastoDevVerbose') === '1';
    if (devToken !== undefined && devToken.length > 0) {
      ImpastoNativeBridge.prepareDevelopment(devToken, this.abilityContext.cacheDir, devVerbose);
    }

    const config: ImpastoAttachConfig = {
      script: options?.script ?? this.extractWantString(want, 'impastoScript'),
      launchUrl: launchUrl,
      renderer: options?.renderer ?? this.parseRenderer(this.extractWantString(want, 'impastoRenderer')),
      locale: settings.locale,
      textScale: settings.textScale,
      dark: settings.dark,
      reduceMotion: settings.reduceMotion,
      boldText: settings.boldText,
      highContrast: settings.highContrast,
      windowSessionId: this.windowSessionId,
      documentDir: this.abilityContext.filesDir,
      cacheDir: this.abilityContext.cacheDir,
      downloadsDir: this.abilityContext.filesDir + '/downloads',
      xcomponentId: this.xcomponentId,
      vsyncMode: this.extractWantString(want, 'impastoVsyncMode'),
      xcRateVote: this.extractWantBool(want, 'impastoXcRateVote'),
      dvsync: this.extractWantBool(want, 'impastoDvsync'),
      primeTouch: this.extractWantBool(want, 'impastoPrimeTouch'),
      adaptiveDirect: this.extractWantBool(want, 'impastoAdaptiveDirect'),
      incrementalPresent: this.extractWantBool(want, 'impastoIncrementalPresent'),
      imageDma: this.extractWantBool(want, 'impastoImageDma'),
      fpsReporter: this.extractWantBool(want, 'impastoFpsReporter'),
      experimentalOpenGtx: this.extractWantBool(want, 'impastoExperimentalOpenGtx'),
      experimentalLittleCoreAffinity: this.extractWantBool(want, 'impastoLittleCoreAffinity'),
    };

    const callbacks: ImpastoHostCallbacks = {
      onSessionStarted: (status: number) => {
        if (status === 0 && this.handle !== 0n) {
          ImpastoNativeBridge.sessionReady(this.handle);
        } else {
          hilog.error(LOG_DOMAIN, LOG_TAG, 'Impasto session failed to start: %{public}d', status);
        }
      },
      onFirstFrameSubmitted: (_surfaceId: bigint) => {
        hilog.info(LOG_DOMAIN, LOG_TAG, 'Impasto first frame submitted');
      },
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
      finishHost: () => {
        this.abilityContext.terminateSelf().catch(() => {});
      },
      dispatchNativeRequest: (id: bigint, operation: string, payload: string) => {
        this.handleNativeRequest(id, operation, payload);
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

    this.handle = ImpastoNativeBridge.attach(config, callbacks, this.abilityContext.resourceManager);
    if (this.handle === 0n) {
      hilog.error(LOG_DOMAIN, LOG_TAG, 'ImpastoNativeBridge.attach returned 0');
      return;
    }

    this.attachedPlugins = ImpastoPluginRegistry.allPlugins();
    for (const plugin of this.attachedPlugins) {
      if (plugin.onAttach !== undefined) {
        plugin.onAttach(this);
      }
    }

    if (devToken !== undefined && devToken.length > 0) {
      const bundleName = this.abilityContext.applicationInfo?.name ?? 'impasto.app';
      this.devPort = ImpastoNativeBridge.startDevelopment(this.handle, bundleName);
      if (this.devPort > 0) {
        hilog.info(LOG_DOMAIN, LOG_TAG, 'IMPASTO_DEV_PORT=%{public}d', this.devPort);
      }
    }
  }

  bindXComponent(id?: string): void {
    if (this.handle === 0n) {
      return;
    }
    ImpastoNativeBridge.attachXComponent(this.handle, id ?? this.xcomponentId);
    this.pushMetrics();
  }

  attachSurfaceHolder(frameNode: Object): boolean {
    if (this.handle === 0n) {
      return false;
    }
    const ok = ImpastoNativeBridge.attachSurfaceHolder(this.handle, frameNode);
    if (ok) {
      this.pushMetrics();
    }
    return ok;
  }

  registerPlatformViewNode(id: string, frameNode: Object): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.registerPlatformViewNode(this.handle, id, frameNode);
  }

  unregisterPlatformViewNode(id: string): void {
    if (this.handle === 0n) {
      return;
    }
    ImpastoNativeBridge.unregisterPlatformViewNode(this.handle, id);
  }

  setWindowSystemBars(statusBar: boolean, navBar: boolean): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.setWindowSystemBars(this.handle, statusBar, navBar);
  }

  setWindowKeepScreenOn(keepOn: boolean): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.setWindowKeepScreenOn(this.handle, keepOn);
  }

  attachWindow(win: window.Window): void {
    this.mainWindow = win;
    try {
      win.setWindowLayoutFullScreen(true).catch(() => {});
    } catch {
      // Ignore if window does not allow immersive full-screen.
    }
    this.refreshDisplay();
    this.refreshWindowMetrics(win);

    win.on('windowSizeChange', (size: window.Size) => {
      this.widthPx = size.width;
      this.heightPx = size.height;
      this.pushMetrics();
    });
    win.on('avoidAreaChange', (event: window.AvoidAreaOptions) => {
      this.applyAvoidArea(event.type, event.area);
      this.pushMetrics();
    });
    win.on('keyboardHeightChange', (height: number) => {
      this.imeBottom = Math.max(0, Math.round(height));
      this.pushMetrics();
    });
    win.on('windowEvent', (event: window.WindowEventType) => {
      if (this.handle === 0n) {
        return;
      }
      if (event === window.WindowEventType.WINDOW_ACTIVE) {
        ImpastoNativeBridge.focus(this.handle, true);
      } else if (event === window.WindowEventType.WINDOW_INACTIVE) {
        ImpastoNativeBridge.focus(this.handle, false);
      }
    });
  }

  onNewWant(want: Want): void {
    if (this.handle === 0n) {
      return;
    }
    const url = this.extractLaunchUrl(want);
    if (url !== undefined) {
      ImpastoNativeBridge.launchUrl(this.handle, url);
    }
  }

  onForeground(): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.lifecycle(this.handle, 'resumed');
    }
  }

  onBackground(): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.lifecycle(this.handle, 'hidden');
    }
  }

  onMemoryLevel(): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.trimMemory(this.handle);
    }
  }

  onConfigurationUpdate(config: Configuration): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.updateSettings(this.handle, this.readSettings(config));
    }
  }

  onBackPress(): boolean {
    if (this.handle === 0n) {
      return false;
    }
    if (this.backEnabled || this.imeBottom > 0) {
      ImpastoNativeBridge.back(this.handle);
      return true;
    }
    return false;
  }

  destroy(): void {
    for (const plugin of this.attachedPlugins) {
      if (plugin.onDetach !== undefined) {
        plugin.onDetach();
      }
    }
    this.attachedPlugins = [];
    if (this.handle !== 0n) {
      if (this.devPort > 0) {
        ImpastoNativeBridge.stopDevelopment(this.handle);
        this.devPort = 0;
      }
      ImpastoNativeBridge.detach(this.handle);
      this.handle = 0n;
    }
    if (this.windowSessionId !== 0n) {
      ImpastoNativeBridge.closeWindowSession(this.windowSessionId);
      this.windowSessionId = 0n;
    }
    this.mainWindow = null;
  }

  // ---- ImpastoPluginHostContext ----

  emitEvent(topic: string, payload: string): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.platformEvent(this.handle, topic, payload);
  }

  supportsHardwareTextures(): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.supportsHardwareTextures(this.handle);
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
    ImpastoNativeBridge.publishExternalTexture(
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
    return ImpastoNativeBridge.publishHardwareTexture(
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

  registerPlatformViewFactory(factory: PlatformViewFactory): void {
    ImpastoPluginRegistry.registerPlatformViewFactory(factory);
  }

  // ---- Internal helpers ----

  private handleNativeRequest(id: bigint, operation: string, payload: string): void {
    const plugin = ImpastoPluginRegistry.findPlugin(operation);
    if (plugin === undefined) {
      if (this.handle !== 0n) {
        ImpastoNativeBridge.platformResult(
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
          ImpastoNativeBridge.platformResult(this.handle, id, result, null);
        }
      })
      .catch((err: Error) => {
        if (this.handle !== 0n) {
          ImpastoNativeBridge.platformResult(this.handle, id, null, err?.message ?? String(err));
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
        ImpastoNativeBridge.updateWindowDisplay(this.handle, {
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
    this.pushMetrics();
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

  private pushMetrics(): void {
    if (this.handle === 0n || this.widthPx <= 0 || this.heightPx <= 0) {
      return;
    }
    const payload: ImpastoMetricsPayload = {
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
    ImpastoNativeBridge.updateMetrics(this.handle, payload);
  }

  private readSettings(config: Configuration): ImpastoSettingsPayload {
    const dark = config.colorMode === ConfigurationConstant.ColorMode.COLOR_MODE_DARK;
    const textScale =
      config.fontSizeScale !== undefined && config.fontSizeScale > 0 ? config.fontSizeScale : 1.0;
    const boldText =
      config.fontWeightScale !== undefined && config.fontWeightScale > 1.05;
    return {
      locale: config.language ?? 'zh-CN',
      textScale: textScale,
      dark: dark,
      reduceMotion: false,
      boldText: boldText,
      highContrast: false,
    };
  }

  private extractLaunchUrl(want?: Want): string | undefined {
    if (want === undefined) {
      return undefined;
    }
    if (want.uri !== undefined && want.uri.trim().length > 0) {
      return want.uri.trim();
    }
    return this.extractWantString(want, 'impastoLaunchUrl');
  }

  private extractWantString(want: Want | undefined, key: string): string | undefined {
    if (want === undefined || want.parameters === undefined) {
      return undefined;
    }
    const value = want.parameters[key];
    return typeof value === 'string' && value.length > 0 ? value : undefined;
  }

  private extractWantBool(want: Want | undefined, key: string): boolean | undefined {
    if (want === undefined || want.parameters === undefined) {
      return undefined;
    }
    const value = want.parameters[key];
    if (typeof value === 'boolean') {
      return value;
    }
    if (typeof value === 'string') {
      const lower = value.trim().toLowerCase();
      if (lower === '1' || lower === 'true' || lower === 'yes' || lower === 'on') {
        return true;
      }
      if (lower === '0' || lower === 'false' || lower === 'no' || lower === 'off') {
        return false;
      }
    }
    if (typeof value === 'number') {
      return value !== 0;
    }
    return undefined;
  }

  private parseRenderer(raw?: string): 'auto' | 'vulkan' | 'gles' {
    if (raw === 'vulkan' || raw === 'gles') {
      return raw;
    }
    return 'auto';
  }
}
