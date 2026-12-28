import type { resourceManager } from '@kit.LocalizationKit';

export interface ImpastoAttachConfig {
  script?: string;
  launchUrl?: string;
  savedState?: string;
  replayedWant?: boolean;
  renderer?: 'auto' | 'vulkan' | 'gles';
  locale?: string;
  textScale?: number;
  dark?: boolean;
  reduceMotion?: boolean;
  boldText?: boolean;
  highContrast?: boolean;
  windowSessionId?: bigint;
  documentDir?: string;
  cacheDir?: string;
  downloadsDir?: string;
  xcomponentId?: string;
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

export interface ImpastoHostCallbacks {
  onSessionStarted: (status: number) => void;
  onFirstFrameSubmitted: (surfaceId: bigint) => void;
  setBackEnabled: (enabled: boolean) => void;
  dispatchBackFallback: () => void;
  finishHost: () => void;
  dispatchNativeRequest: (id: bigint, operation: string, payload: string) => void;
  placePlatformViews: (surfaceId: bigint, placementsJson: string) => void;
}

export interface ImpastoMetricsPayload {
  width: number;
  height: number;
  density: number;
  padLeft: number;
  padTop: number;
  padRight: number;
  padBottom: number;
  imeLeft: number;
  imeTop: number;
  imeRight: number;
  imeBottom: number;
  gestureLeft: number;
  gestureTop: number;
  gestureRight: number;
  gestureBottom: number;
}

export interface ImpastoSettingsPayload {
  locale: string;
  textScale: number;
  dark: boolean;
  reduceMotion: boolean;
  boldText: boolean;
  highContrast: boolean;
}

export interface ImpastoDisplayFeaturePayload {
  x: number;
  y: number;
  w: number;
  h: number;
  kind: number;
  posture: number;
  separating: boolean;
}

export interface ImpastoWindowDisplayPayload {
  displayId: number;
  refreshRate: number;
  density: number;
  features: ImpastoDisplayFeaturePayload[];
  windowId?: number;
  supportedRefreshRates?: number[];
}

export const createWindowSession: () => bigint;
export const closeWindowSession: (id: bigint) => void;
export const attach: (
  config: ImpastoAttachConfig,
  callbacks: ImpastoHostCallbacks,
  resMgr: resourceManager.ResourceManager
) => bigint;
export const detach: (handle: bigint) => void;
export const attachXComponent: (handle: bigint, xcomponentId: string) => boolean;
export const attachSurfaceHolder: (handle: bigint, frameNode: Object) => boolean;
export const registerPlatformViewNode: (handle: bigint, id: string, frameNode: Object) => boolean;
export const unregisterPlatformViewNode: (handle: bigint, id: string) => void;
export const setWindowSystemBars: (handle: bigint, statusBar: boolean, navBar: boolean) => boolean;
export const setWindowKeepScreenOn: (handle: bigint, keepOn: boolean) => boolean;
export const sessionReady: (handle: bigint) => void;
export const updateMetrics: (handle: bigint, metrics: ImpastoMetricsPayload) => void;
export const updateSettings: (handle: bigint, settings: ImpastoSettingsPayload) => void;
export const updateWindowDisplay: (handle: bigint, display: ImpastoWindowDisplayPayload) => void;
export const lifecycle: (handle: bigint, state: string) => void;
export const focus: (handle: bigint, focused: boolean) => void;
export const trimMemory: (handle: bigint) => void;
export const back: (handle: bigint) => void;
export const backGesture: (handle: bigint, phase: number, value: number) => void;
export const launchUrl: (handle: bigint, url: string) => void;
export const invalidate: (handle: bigint) => void;
export const savedState: (handle: bigint) => string | null;
export const platformResult: (
  handle: bigint,
  requestId: bigint,
  payload: string | null,
  error: string | null
) => boolean;
export const platformPending: (handle: bigint, requestId: bigint) => boolean;
export const platformEvent: (handle: bigint, topic: string, payload: string) => boolean;
export const supportsHardwareTextures: (handle: bigint) => boolean;
export const publishExternalTexture: (
  handle: bigint,
  name: string,
  width: number,
  height: number,
  bytes: ArrayBuffer | Uint8Array | null,
  transformBits: number,
  aspect: number
) => void;
export const publishHardwareTexture: (
  handle: bigint,
  name: string,
  nativeBufferPtr: bigint,
  fenceFd: number,
  width: number,
  height: number,
  transformBits: number,
  aspect: number
) => boolean;
export const textureGeometry: (
  handle: bigint,
  name: string,
  transformBits: number,
  aspect: number
) => void;
export const textureRejected: (handle: bigint) => void;
export const semanticsEnabled: (handle: bigint, enabled: boolean, autofill: boolean) => void;
export const contextAction: (handle: bigint, kind: number, text?: string) => void;
export const prepareDevelopment: (token: string, caches: string, verbose: boolean) => boolean;
export const startDevelopment: (handle: bigint, packageName: string) => number;
export const stopDevelopment: (handle: bigint) => void;
export const developmentFile: (handle: bigint, revision: bigint) => void;
