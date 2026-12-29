import type { common } from '@kit.AbilityKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import type {
  ImpastoRuntimeCallbacks,
  ImpastoRuntimeConfig,
  ImpastoScriptCallbacks,
  ImpastoScriptConfig,
} from './NativeBridge';
import { ImpastoNativeBridge } from './NativeBridge';
import {
  ImpastoOhosPlugin,
  ImpastoPluginHostContext,
  PlatformViewFactory,
} from './ImpastoOhosPlugin';
import { ImpastoWindow, ImpastoWindowOptions } from './ImpastoWindow';

const LOG_DOMAIN: number = 0xD001;
const LOG_TAG: string = 'ImpastoRuntime';

export enum ImpastoScriptExecutionPolicy {
  MainInteractive = 0,
  BackgroundPool = 1,
}

export enum ImpastoScriptEvictionPolicy {
  Never = 0,
  LruBackground = 1,
}

export enum ImpastoMemoryPressureLevel {
  Moderate = 0,
  Background = 1,
  Critical = 2,
}

export enum ImpastoSnapshotTier {
  None = 0,
  GpuTexture = 1,
  CompressedBitmap = 2,
  ThemeColor = 3,
}

export enum ImpastoScriptContextState {
  Created = 0,
  Preparing = 1,
  Ready = 2,
  Attached = 3,
  Detached = 4,
  Failed = 5,
  Disposed = 6,
}

export interface ImpastoRuntimeOptions {
  renderer?: 'auto' | 'vulkan' | 'gles';
  executionPolicy?: ImpastoScriptExecutionPolicy;
  maxLanes?: number;
  evictionPolicy?: ImpastoScriptEvictionPolicy;
  maxBackgroundContexts?: number;
  documentDir?: string;
  cacheDir?: string;
  downloadsDir?: string;
  vsyncMode?: string;
  xcRateVote?: boolean;
  dvsync?: boolean;
  primeTouch?: boolean;
  adaptiveDirect?: boolean;
  incrementalPresent?: boolean;
  imageDma?: boolean;
  fpsReporter?: boolean;
  experimentalOpenGtx?: boolean;
  experimentalLittleCoreAffinity?: boolean;
}

export interface ImpastoScriptContextOptions {
  script?: string;
  launchUrl?: string;
  sharedStateGroup?: SharedStateGroup;
}

export class SharedStateGroup {
  readonly runtime: ImpastoRuntime;
  private handle: bigint;

  constructor(runtime: ImpastoRuntime, handle: bigint) {
    this.runtime = runtime;
    this.handle = handle;
  }

  get nativeHandle(): bigint {
    return this.handle;
  }

  close(): void {
    if (this.handle === 0n) {
      return;
    }
    const handle = this.handle;
    this.handle = 0n;
    this.runtime._unregisterSharedStateGroup(this);
    ImpastoNativeBridge.closeSharedStateGroup(handle);
  }
}

export class ImpastoScriptContext {
  readonly runtime: ImpastoRuntime;
  private handle: bigint;
  private readyPromise: Promise<void> | null = null;
  private resolveReady: (() => void) | null = null;
  private rejectReady: ((err: Error) => void) | null = null;
  private prepared: boolean = false;
  private readyStatus: number | null = null;

  constructor(runtime: ImpastoRuntime, options?: ImpastoScriptContextOptions) {
    this.runtime = runtime;
    const config: ImpastoScriptConfig = {
      script: options?.script,
      launchUrl: options?.launchUrl,
      sharedStateGroup: options?.sharedStateGroup?.nativeHandle,
    };
    const callbacks: ImpastoScriptCallbacks = {
      onScriptReady: (status: number) => {
        this.readyStatus = status;
        if (status === 0) {
          this.resolveReady?.();
        } else {
          this.rejectReady?.(new Error('Impasto script failed to prepare: status=' + status));
        }
        this.resolveReady = null;
        this.rejectReady = null;
      },
    };
    this.handle = ImpastoNativeBridge.createScriptContext(runtime.nativeHandle, config, callbacks);
    if (this.handle === 0n) {
      throw new Error('Failed to create native ImpastoScriptContext');
    }
  }

  get nativeHandle(): bigint {
    return this.handle;
  }

  get state(): ImpastoScriptContextState {
    if (this.handle === 0n) {
      return ImpastoScriptContextState.Disposed;
    }
    return ImpastoNativeBridge.scriptState(this.handle) as ImpastoScriptContextState;
  }

  prepare(): Promise<void> {
    if (this.handle === 0n) {
      return Promise.reject(new Error('ImpastoScriptContext is disposed'));
    }
    if (this.readyStatus !== null) {
      if (this.readyStatus === 0) {
        return Promise.resolve();
      }
      return Promise.reject(new Error('Impasto script failed to prepare: status=' + this.readyStatus));
    }
    if (this.readyPromise === null) {
      this.readyPromise = new Promise<void>((resolve, reject) => {
        this.resolveReady = resolve;
        this.rejectReady = reject;
      });
    }
    if (!this.prepared) {
      this.prepared = true;
      ImpastoNativeBridge.prepareScriptContext(this.handle);
    }
    return this.readyPromise;
  }

  runGc(): void {
    if (this.handle !== 0n) {
      ImpastoNativeBridge.runScriptGc(this.handle);
    }
  }

  close(): void {
    if (this.handle === 0n) {
      return;
    }
    const handle = this.handle;
    this.handle = 0n;
    this.runtime._unregisterScriptContext(this);
    if (this.rejectReady !== null) {
      this.rejectReady(new Error('ImpastoScriptContext closed before ready'));
      this.resolveReady = null;
      this.rejectReady = null;
    }
    ImpastoNativeBridge.closeScriptContext(handle);
  }
}

export class ImpastoRuntime implements ImpastoPluginHostContext {
  readonly context: common.Context;
  private handle: bigint;
  private readonly plugins: Map<string, ImpastoOhosPlugin> = new Map();
  private readonly viewFactories: Map<string, PlatformViewFactory> = new Map();
  private readonly windows: Set<ImpastoWindow> = new Set();
  private readonly scripts: Set<ImpastoScriptContext> = new Set();
  private readonly sharedStateGroups: Set<SharedStateGroup> = new Set();
  private activeWindow: ImpastoWindow | null = null;

  private constructor(context: common.Context, options?: ImpastoRuntimeOptions) {
    this.context = context;
    const config: ImpastoRuntimeConfig = {
      renderer: options?.renderer ?? 'auto',
      executionPolicy: options?.executionPolicy ?? ImpastoScriptExecutionPolicy.MainInteractive,
      maxLanes: options?.maxLanes,
      evictionPolicy: options?.evictionPolicy ?? ImpastoScriptEvictionPolicy.Never,
      maxBackgroundContexts: options?.maxBackgroundContexts,
      documentDir: options?.documentDir ?? context.filesDir,
      cacheDir: options?.cacheDir ?? context.cacheDir,
      downloadsDir: options?.downloadsDir ?? context.filesDir + '/downloads',
      vsyncMode: options?.vsyncMode,
      xcRateVote: options?.xcRateVote,
      dvsync: options?.dvsync,
      primeTouch: options?.primeTouch,
      adaptiveDirect: options?.adaptiveDirect,
      incrementalPresent: options?.incrementalPresent,
      imageDma: options?.imageDma,
      fpsReporter: options?.fpsReporter,
      experimentalOpenGtx: options?.experimentalOpenGtx,
      experimentalLittleCoreAffinity: options?.experimentalLittleCoreAffinity,
    };
    const callbacks: ImpastoRuntimeCallbacks = {
      dispatchNativeRequest: (id: bigint, operation: string, payload: string) => {
        this.handleNativeRequest(id, operation, payload);
      },
    };
    this.handle = ImpastoNativeBridge.createRuntime(config, callbacks, context.resourceManager);
    if (this.handle === 0n) {
      throw new Error('ImpastoNativeBridge.createRuntime returned 0');
    }
  }

  static create(context: common.Context, options?: ImpastoRuntimeOptions): ImpastoRuntime {
    return new ImpastoRuntime(context, options);
  }

  get nativeHandle(): bigint {
    return this.handle;
  }

  get isClosed(): boolean {
    return this.handle === 0n;
  }

  get abilityContext(): common.UIAbilityContext {
    if (this.activeWindow !== null) {
      return this.activeWindow.abilityContext;
    }
    for (const win of this.windows) {
      return win.abilityContext;
    }
    return this.context as common.UIAbilityContext;
  }

  get pluginCount(): number {
    return this.plugins.size;
  }

  hasPlugin(prefix: string): boolean {
    return this.plugins.has(prefix);
  }

  registerPlugin(plugin: ImpastoOhosPlugin): void {
    if (this.handle === 0n) {
      return;
    }
    const existing = this.plugins.get(plugin.prefix);
    if (existing !== undefined) {
      return;
    }
    this.plugins.set(plugin.prefix, plugin);
    plugin.onAttach?.(this);
  }

  registerPlatformViewFactory(factory: PlatformViewFactory): void {
    this.viewFactories.set(factory.kind, factory);
  }

  findPlugin(operation: string): ImpastoOhosPlugin | undefined {
    let matched: ImpastoOhosPlugin | undefined = undefined;
    this.plugins.forEach((plugin: ImpastoOhosPlugin, prefix: string) => {
      if (
        operation === prefix ||
        operation.startsWith(prefix + '/') ||
        operation.startsWith(prefix + '.')
      ) {
        if (matched === undefined || prefix.length > matched.prefix.length) {
          matched = plugin;
        }
      }
    });
    return matched;
  }

  findPlatformViewFactory(kind: string): PlatformViewFactory | undefined {
    return this.viewFactories.get(kind);
  }

  createSharedStateGroup(): SharedStateGroup {
    if (this.handle === 0n) {
      throw new Error('ImpastoRuntime is closed');
    }
    const groupHandle = ImpastoNativeBridge.createSharedStateGroup(this.handle);
    if (groupHandle === 0n) {
      throw new Error('Failed to create native SharedStateGroup');
    }
    const group = new SharedStateGroup(this, groupHandle);
    this.sharedStateGroups.add(group);
    return group;
  }

  createWindow(
    abilityContext: common.UIAbilityContext,
    options?: ImpastoWindowOptions
  ): ImpastoWindow {
    if (this.handle === 0n) {
      throw new Error('ImpastoRuntime is closed');
    }
    const win = new ImpastoWindow(this, abilityContext, options);
    this.windows.add(win);
    if (this.activeWindow === null) {
      this.activeWindow = win;
    }
    return win;
  }

  createScriptContext(options?: ImpastoScriptContextOptions): ImpastoScriptContext {
    if (this.handle === 0n) {
      throw new Error('ImpastoRuntime is closed');
    }
    const script = new ImpastoScriptContext(this, options);
    this.scripts.add(script);
    return script;
  }

  openUrl(url: string): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.runtimeOpenUrl(this.handle, url);
  }

  trimMemory(level: ImpastoMemoryPressureLevel): void {
    if (this.handle === 0n) {
      return;
    }
    ImpastoNativeBridge.runtimeTrimMemory(this.handle, level);
  }

  emitEvent(topic: string, payload: string): boolean {
    if (this.handle === 0n) {
      return false;
    }
    return ImpastoNativeBridge.runtimePlatformEvent(this.handle, topic, payload);
  }

  supportsHardwareTextures(): boolean {
    return this.activeWindow?.supportsHardwareTextures() ?? false;
  }

  publishExternalTexture(
    name: string,
    width: number,
    height: number,
    bytes: ArrayBuffer | Uint8Array | null,
    transformBits: number = 0,
    aspect: number = 1.0
  ): void {
    this.activeWindow?.publishExternalTexture(name, width, height, bytes, transformBits, aspect);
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
    return (
      this.activeWindow?.publishHardwareTexture(
        name,
        nativeBufferPtr,
        fenceFd,
        width,
        height,
        transformBits,
        aspect
      ) ?? false
    );
  }

  close(): void {
    if (this.handle === 0n) {
      return;
    }
    // Strict reverse teardown order: Windows (and child Surfaces) -> ScriptContexts -> SharedStateGroups -> Plugins -> Runtime
    for (const win of Array.from(this.windows)) {
      win.close();
    }
    this.windows.clear();
    this.activeWindow = null;

    for (const script of Array.from(this.scripts)) {
      script.close();
    }
    this.scripts.clear();

    for (const group of Array.from(this.sharedStateGroups)) {
      group.close();
    }
    this.sharedStateGroups.clear();

    this.plugins.forEach((plugin: ImpastoOhosPlugin) => {
      try {
        plugin.onDetach?.();
      } catch (err) {
        hilog.error(LOG_DOMAIN, LOG_TAG, 'Plugin onDetach error: %{public}s', String(err));
      }
    });
    this.plugins.clear();
    this.viewFactories.clear();

    const handle = this.handle;
    this.handle = 0n;
    ImpastoNativeBridge.closeRuntime(handle);
  }

  // ---- Internal lifecycle hooks ----

  _setActiveWindow(window: ImpastoWindow): void {
    if (this.windows.has(window)) {
      this.activeWindow = window;
    }
  }

  _unregisterWindow(window: ImpastoWindow): void {
    this.windows.delete(window);
    if (this.activeWindow === window) {
      this.activeWindow = null;
      for (const remaining of this.windows) {
        this.activeWindow = remaining;
        break;
      }
    }
  }

  _unregisterScriptContext(script: ImpastoScriptContext): void {
    this.scripts.delete(script);
  }

  _unregisterSharedStateGroup(group: SharedStateGroup): void {
    this.sharedStateGroups.delete(group);
  }

  private handleNativeRequest(id: bigint, operation: string, payload: string): void {
    const plugin = this.findPlugin(operation);
    if (plugin === undefined) {
      if (this.handle !== 0n) {
        ImpastoNativeBridge.runtimePlatformResult(
          this.handle,
          id,
          null,
          'unsupported_operation:' + operation
        );
      }
      return;
    }
    const targetContext: ImpastoPluginHostContext = this.activeWindow ?? this;
    plugin
      .handleRequest(operation, payload, targetContext)
      .then((result: string | null) => {
        if (this.handle !== 0n) {
          ImpastoNativeBridge.runtimePlatformResult(this.handle, id, result, null);
        }
      })
      .catch((err: Error) => {
        if (this.handle !== 0n) {
          ImpastoNativeBridge.runtimePlatformResult(
            this.handle,
            id,
            null,
            err?.message ?? String(err)
          );
        }
      });
  }
}
