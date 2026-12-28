import native, {
  ImpastoAttachConfig,
  ImpastoHostCallbacks,
  ImpastoMetricsPayload,
  ImpastoSettingsPayload,
  ImpastoWindowDisplayPayload,
} from 'libimpasto.so';
import type { resourceManager } from '@kit.LocalizationKit';

export type {
  ImpastoAttachConfig,
  ImpastoHostCallbacks,
  ImpastoMetricsPayload,
  ImpastoSettingsPayload,
  ImpastoWindowDisplayPayload,
};

export class ImpastoNativeBridge {
  static createWindowSession(): bigint {
    return native.createWindowSession();
  }

  static closeWindowSession(id: bigint): void {
    native.closeWindowSession(id);
  }

  static attach(
    config: ImpastoAttachConfig,
    callbacks: ImpastoHostCallbacks,
    resMgr: resourceManager.ResourceManager
  ): bigint {
    return native.attach(config, callbacks, resMgr);
  }

  static detach(handle: bigint): void {
    native.detach(handle);
  }

  static attachXComponent(handle: bigint, xcomponentId: string): boolean {
    return native.attachXComponent(handle, xcomponentId);
  }

  static attachSurfaceHolder(handle: bigint, frameNode: Object): boolean {
    if (typeof native.attachSurfaceHolder === 'function') {
      return native.attachSurfaceHolder(handle, frameNode);
    }
    return false;
  }

  static registerPlatformViewNode(handle: bigint, id: string, frameNode: Object): boolean {
    if (typeof native.registerPlatformViewNode === 'function') {
      return native.registerPlatformViewNode(handle, id, frameNode);
    }
    return false;
  }

  static unregisterPlatformViewNode(handle: bigint, id: string): void {
    if (typeof native.unregisterPlatformViewNode === 'function') {
      native.unregisterPlatformViewNode(handle, id);
    }
  }

  static setWindowSystemBars(handle: bigint, statusBar: boolean, navBar: boolean): boolean {
    if (typeof native.setWindowSystemBars === 'function') {
      return native.setWindowSystemBars(handle, statusBar, navBar);
    }
    return false;
  }

  static setWindowKeepScreenOn(handle: bigint, keepOn: boolean): boolean {
    if (typeof native.setWindowKeepScreenOn === 'function') {
      return native.setWindowKeepScreenOn(handle, keepOn);
    }
    return false;
  }

  static sessionReady(handle: bigint): void {
    native.sessionReady(handle);
  }

  static updateMetrics(handle: bigint, metrics: ImpastoMetricsPayload): void {
    native.updateMetrics(handle, metrics);
  }

  static updateSettings(handle: bigint, settings: ImpastoSettingsPayload): void {
    native.updateSettings(handle, settings);
  }

  static updateWindowDisplay(handle: bigint, display: ImpastoWindowDisplayPayload): void {
    native.updateWindowDisplay(handle, display);
  }

  static lifecycle(handle: bigint, state: string): void {
    native.lifecycle(handle, state);
  }

  static focus(handle: bigint, focused: boolean): void {
    native.focus(handle, focused);
  }

  static trimMemory(handle: bigint): void {
    native.trimMemory(handle);
  }

  static back(handle: bigint): void {
    native.back(handle);
  }

  static backGesture(handle: bigint, phase: number, value: number): void {
    native.backGesture(handle, phase, value);
  }

  static launchUrl(handle: bigint, url: string): void {
    native.launchUrl(handle, url);
  }

  static invalidate(handle: bigint): void {
    native.invalidate(handle);
  }

  static savedState(handle: bigint): string | null {
    return native.savedState(handle);
  }

  static platformResult(
    handle: bigint,
    requestId: bigint,
    payload: string | null,
    error: string | null
  ): boolean {
    return native.platformResult(handle, requestId, payload, error);
  }

  static platformPending(handle: bigint, requestId: bigint): boolean {
    return native.platformPending(handle, requestId);
  }

  static platformEvent(handle: bigint, topic: string, payload: string): boolean {
    return native.platformEvent(handle, topic, payload);
  }

  static supportsHardwareTextures(handle: bigint): boolean {
    return native.supportsHardwareTextures(handle);
  }

  static publishExternalTexture(
    handle: bigint,
    name: string,
    width: number,
    height: number,
    bytes: ArrayBuffer | Uint8Array | null,
    transformBits: number,
    aspect: number
  ): void {
    native.publishExternalTexture(handle, name, width, height, bytes, transformBits, aspect);
  }

  static publishHardwareTexture(
    handle: bigint,
    name: string,
    nativeBufferPtr: bigint,
    fenceFd: number,
    width: number,
    height: number,
    transformBits: number,
    aspect: number
  ): boolean {
    return native.publishHardwareTexture(
      handle,
      name,
      nativeBufferPtr,
      fenceFd,
      width,
      height,
      transformBits,
      aspect
    );
  }

  static semanticsEnabled(handle: bigint, enabled: boolean, autofill: boolean): void {
    native.semanticsEnabled(handle, enabled, autofill);
  }

  static prepareDevelopment(token: string, caches: string, verbose: boolean): boolean {
    if (typeof native.prepareDevelopment === 'function') {
      return native.prepareDevelopment(token, caches, verbose);
    }
    return false;
  }

  static startDevelopment(handle: bigint, packageName: string): number {
    if (typeof native.startDevelopment === 'function') {
      return native.startDevelopment(handle, packageName);
    }
    return 0;
  }

  static stopDevelopment(handle: bigint): void {
    if (typeof native.stopDevelopment === 'function') {
      native.stopDevelopment(handle);
    }
  }
}
