import native, {
  ImpastoDisplayFeaturePayload,
  ImpastoMetricsPayload,
  ImpastoRuntimeCallbacks,
  ImpastoRuntimeConfig,
  ImpastoScriptCallbacks,
  ImpastoScriptConfig,
  ImpastoSettingsPayload,
  ImpastoSurfaceCallbacks,
  ImpastoSurfaceConfig,
  ImpastoWindowCallbacks,
  ImpastoWindowDisplayPayload,
} from 'libimpasto.so';
import type { resourceManager } from '@kit.LocalizationKit';

export type {
  ImpastoDisplayFeaturePayload,
  ImpastoMetricsPayload,
  ImpastoRuntimeCallbacks,
  ImpastoRuntimeConfig,
  ImpastoScriptCallbacks,
  ImpastoScriptConfig,
  ImpastoSettingsPayload,
  ImpastoSurfaceCallbacks,
  ImpastoSurfaceConfig,
  ImpastoWindowCallbacks,
  ImpastoWindowDisplayPayload,
};

export class ImpastoNativeBridge {
  // ---- Runtime ----

  static createRuntime(
    config: ImpastoRuntimeConfig,
    callbacks: ImpastoRuntimeCallbacks,
    resMgr: resourceManager.ResourceManager
  ): bigint {
    return native.createRuntime(config, callbacks, resMgr);
  }

  static runtimeTrimMemory(runtime: bigint, level: number): void {
    native.runtimeTrimMemory(runtime, level);
  }

  static runtimeOpenUrl(runtime: bigint, url: string): boolean {
    return native.runtimeOpenUrl(runtime, url);
  }

  static runtimePlatformPending(runtime: bigint, requestId: bigint): boolean {
    return native.runtimePlatformPending(runtime, requestId);
  }

  static runtimePlatformResult(
    runtime: bigint,
    requestId: bigint,
    payload: string | null,
    error: string | null
  ): boolean {
    return native.runtimePlatformResult(runtime, requestId, payload, error);
  }

  static runtimePlatformEvent(runtime: bigint, topic: string, payload: string): boolean {
    return native.runtimePlatformEvent(runtime, topic, payload);
  }

  static closeRuntime(runtime: bigint): void {
    native.closeRuntime(runtime);
  }

  // ---- SharedStateGroup ----

  static createSharedStateGroup(runtime: bigint): bigint {
    return native.createSharedStateGroup(runtime);
  }

  static closeSharedStateGroup(group: bigint): void {
    native.closeSharedStateGroup(group);
  }

  // ---- Window ----

  static createWindow(
    runtime: bigint,
    settings: ImpastoSettingsPayload,
    callbacks: ImpastoWindowCallbacks
  ): bigint {
    return native.createWindow(runtime, settings, callbacks);
  }

  static windowLifecycle(window: bigint, state: string): void {
    native.windowLifecycle(window, state);
  }

  static windowFocus(window: bigint, focused: boolean): void {
    native.windowFocus(window, focused);
  }

  static windowSettings(window: bigint, settings: ImpastoSettingsPayload): void {
    native.windowSettings(window, settings);
  }

  static windowDisplay(window: bigint, display: ImpastoWindowDisplayPayload): void {
    native.windowDisplay(window, display);
  }

  static windowPowerSource(window: bigint, externalPower: boolean): void {
    native.windowPowerSource(window, externalPower);
  }

  static windowOpenUrl(window: bigint, url: string): void {
    native.windowOpenUrl(window, url);
  }

  static windowBack(window: bigint): boolean {
    return native.windowBack(window);
  }

  static windowBackGesture(window: bigint, phase: number, value: number): boolean {
    return native.windowBackGesture(window, phase, value);
  }

  static windowSystemBars(window: bigint, statusBar: boolean, navBar: boolean): boolean {
    return native.windowSystemBars(window, statusBar, navBar);
  }

  static windowKeepScreenOn(window: bigint, keepOn: boolean): boolean {
    return native.windowKeepScreenOn(window, keepOn);
  }

  static windowPlatformPending(window: bigint, requestId: bigint): boolean {
    return native.windowPlatformPending(window, requestId);
  }

  static windowPlatformResult(
    window: bigint,
    requestId: bigint,
    payload: string | null,
    error: string | null
  ): boolean {
    return native.windowPlatformResult(window, requestId, payload, error);
  }

  static windowPlatformEvent(window: bigint, topic: string, payload: string): boolean {
    return native.windowPlatformEvent(window, topic, payload);
  }

  static closeWindow(window: bigint): void {
    native.closeWindow(window);
  }

  // ---- Surface ----

  static createSurface(
    window: bigint,
    config: ImpastoSurfaceConfig,
    callbacks: ImpastoSurfaceCallbacks
  ): bigint {
    return native.createSurface(window, config, callbacks);
  }

  static surfaceAttachXComponent(surface: bigint, xcomponentId: string): boolean {
    return native.surfaceAttachXComponent(surface, xcomponentId);
  }

  static surfaceAttachSurfaceHolder(surface: bigint, frameNode: Object): boolean {
    if (typeof native.surfaceAttachSurfaceHolder === 'function') {
      return native.surfaceAttachSurfaceHolder(surface, frameNode);
    }
    return false;
  }

  static surfaceUpdateMetrics(surface: bigint, metrics: ImpastoMetricsPayload): void {
    native.surfaceUpdateMetrics(surface, metrics);
  }

  static surfaceAttachScript(
    surface: bigint,
    script: bigint,
    restoreFromSurfaceState: boolean
  ): bigint {
    return native.surfaceAttachScript(surface, script, restoreFromSurfaceState);
  }

  static surfaceDetachScript(surface: bigint, keepSnapshot: boolean): boolean {
    return native.surfaceDetachScript(surface, keepSnapshot);
  }

  static surfaceEvictScript(surface: bigint, keepSnapshot: boolean): bigint {
    return native.surfaceEvictScript(surface, keepSnapshot);
  }

  static surfaceExportState(surface: bigint): string | null {
    return native.surfaceExportState(surface);
  }

  static surfaceImportState(surface: bigint, snapshot: string | null): void {
    native.surfaceImportState(surface, snapshot);
  }

  static surfaceSnapshotTier(surface: bigint): number {
    return native.surfaceSnapshotTier(surface);
  }

  static surfaceRequestFocus(surface: bigint): void {
    native.surfaceRequestFocus(surface);
  }

  static surfaceInvalidate(surface: bigint): void {
    native.surfaceInvalidate(surface);
  }

  static surfaceRegisterPlatformViewNode(
    surface: bigint,
    id: string,
    frameNode: Object
  ): boolean {
    if (typeof native.surfaceRegisterPlatformViewNode === 'function') {
      return native.surfaceRegisterPlatformViewNode(surface, id, frameNode);
    }
    return false;
  }

  static surfaceUnregisterPlatformViewNode(surface: bigint, id: string): void {
    if (typeof native.surfaceUnregisterPlatformViewNode === 'function') {
      native.surfaceUnregisterPlatformViewNode(surface, id);
    }
  }

  static surfaceBack(surface: bigint): void {
    native.surfaceBack(surface);
  }

  static surfaceBackGesture(surface: bigint, phase: number, value: number): void {
    native.surfaceBackGesture(surface, phase, value);
  }

  static surfaceSupportsHardwareTextures(surface: bigint): boolean {
    return native.surfaceSupportsHardwareTextures(surface);
  }

  static surfacePublishExternalTexture(
    surface: bigint,
    name: string,
    width: number,
    height: number,
    bytes: ArrayBuffer | Uint8Array | null,
    transformBits: number,
    aspect: number
  ): void {
    native.surfacePublishExternalTexture(
      surface,
      name,
      width,
      height,
      bytes,
      transformBits,
      aspect
    );
  }

  static surfacePublishHardwareTexture(
    surface: bigint,
    name: string,
    nativeBufferPtr: bigint,
    fenceFd: number,
    width: number,
    height: number,
    transformBits: number,
    aspect: number
  ): boolean {
    return native.surfacePublishHardwareTexture(
      surface,
      name,
      nativeBufferPtr,
      fenceFd,
      width,
      height,
      transformBits,
      aspect
    );
  }

  static surfaceTextureGeometry(
    surface: bigint,
    name: string,
    transformBits: number,
    aspect: number
  ): void {
    native.surfaceTextureGeometry(surface, name, transformBits, aspect);
  }

  static surfaceTextureRejected(surface: bigint): void {
    native.surfaceTextureRejected(surface);
  }

  static surfaceSemanticsEnabled(surface: bigint, enabled: boolean, autofill: boolean): void {
    native.surfaceSemanticsEnabled(surface, enabled, autofill);
  }

  static surfaceContextAction(surface: bigint, kind: number, text?: string): void {
    native.surfaceContextAction(surface, kind, text);
  }

  static closeSurface(surface: bigint): void {
    native.closeSurface(surface);
  }

  // ---- ScriptContext ----

  static createScriptContext(
    runtime: bigint,
    config: ImpastoScriptConfig,
    callbacks: ImpastoScriptCallbacks
  ): bigint {
    return native.createScriptContext(runtime, config, callbacks);
  }

  static prepareScriptContext(script: bigint): void {
    native.prepareScriptContext(script);
  }

  static runScriptGc(script: bigint): void {
    native.runScriptGc(script);
  }

  static scriptState(script: bigint): number {
    return native.scriptState(script);
  }

  static closeScriptContext(script: bigint): void {
    native.closeScriptContext(script);
  }

  // ---- Development ----

  static prepareDevelopment(token: string, caches: string, verbose: boolean): boolean {
    if (typeof native.prepareDevelopment === 'function') {
      return native.prepareDevelopment(token, caches, verbose);
    }
    return false;
  }

  static startDevelopment(surface: bigint, packageName: string): number {
    if (typeof native.startDevelopment === 'function') {
      return native.startDevelopment(surface, packageName);
    }
    return 0;
  }

  static stopDevelopment(surface: bigint): void {
    if (typeof native.stopDevelopment === 'function') {
      native.stopDevelopment(surface);
    }
  }

  static developmentFile(surface: bigint, revision: bigint): void {
    if (typeof native.developmentFile === 'function') {
      native.developmentFile(surface, revision);
    }
  }
}
