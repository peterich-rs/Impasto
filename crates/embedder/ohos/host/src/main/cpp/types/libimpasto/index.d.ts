import type { resourceManager } from '@kit.LocalizationKit';

export interface ImpastoRuntimeConfig {
  renderer?: 'auto' | 'vulkan' | 'gles';
  executionPolicy?: number;
  maxLanes?: number;
  evictionPolicy?: number;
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

export interface ImpastoRuntimeCallbacks {
  dispatchNativeRequest: (id: bigint, operation: string, payload: string) => void;
}

export interface ImpastoWindowCallbacks {
  setBackEnabled: (enabled: boolean) => void;
  dispatchBackFallback: () => void;
  dispatchNativeRequest: (id: bigint, operation: string, payload: string) => void;
}

export interface ImpastoSurfaceConfig {
  x?: number;
  y?: number;
  width?: number;
  height?: number;
  density?: number;
  backdropArgb?: number;
  sharedStateGroup?: bigint;
  restoredState?: string;
  xcomponentId?: string;
}

export interface ImpastoSurfaceCallbacks {
  onFirstFrameSubmitted: (surfaceId: bigint) => void;
  finishHost: () => void;
  placePlatformViews: (surfaceId: bigint, placementsJson: string) => void;
}

export interface ImpastoScriptConfig {
  script?: string;
  launchUrl?: string;
  sharedStateGroup?: bigint;
}

export interface ImpastoScriptCallbacks {
  onScriptReady: (status: number) => void;
}

export interface ImpastoMetricsPayload {
  x?: number;
  y?: number;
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

// Runtime
export const createRuntime: (
  config: ImpastoRuntimeConfig,
  callbacks: ImpastoRuntimeCallbacks,
  resMgr: resourceManager.ResourceManager
) => bigint;
export const runtimeTrimMemory: (runtime: bigint, level: number) => void;
export const runtimeOpenUrl: (runtime: bigint, url: string) => boolean;
export const runtimePlatformPending: (runtime: bigint, requestId: bigint) => boolean;
export const runtimePlatformResult: (
  runtime: bigint,
  requestId: bigint,
  payload: string | null,
  error: string | null
) => boolean;
export const runtimePlatformEvent: (
  runtime: bigint,
  topic: string,
  payload: string
) => boolean;
export const closeRuntime: (runtime: bigint) => void;

// SharedStateGroup
export const createSharedStateGroup: (runtime: bigint) => bigint;
export const closeSharedStateGroup: (group: bigint) => void;

// Window
export const createWindow: (
  runtime: bigint,
  settings: ImpastoSettingsPayload,
  callbacks: ImpastoWindowCallbacks
) => bigint;
export const windowLifecycle: (window: bigint, state: string) => void;
export const windowFocus: (window: bigint, focused: boolean) => void;
export const windowSettings: (window: bigint, settings: ImpastoSettingsPayload) => void;
export const windowDisplay: (window: bigint, display: ImpastoWindowDisplayPayload) => void;
export const windowPowerSource: (window: bigint, externalPower: boolean) => void;
export const windowOpenUrl: (window: bigint, url: string) => void;
export const windowBack: (window: bigint) => boolean;
export const windowBackGesture: (window: bigint, phase: number, value: number) => boolean;
export const windowSystemBars: (window: bigint, statusBar: boolean, navBar: boolean) => boolean;
export const windowKeepScreenOn: (window: bigint, keepOn: boolean) => boolean;
export const windowPlatformPending: (window: bigint, requestId: bigint) => boolean;
export const windowPlatformResult: (
  window: bigint,
  requestId: bigint,
  payload: string | null,
  error: string | null
) => boolean;
export const windowPlatformEvent: (window: bigint, topic: string, payload: string) => boolean;
export const closeWindow: (window: bigint) => void;

// Surface
export const createSurface: (
  window: bigint,
  config: ImpastoSurfaceConfig,
  callbacks: ImpastoSurfaceCallbacks
) => bigint;
export const surfaceAttachXComponent: (surface: bigint, xcomponentId: string) => boolean;
export const surfaceAttachSurfaceHolder: (surface: bigint, frameNode: Object) => boolean;
export const surfaceUpdateMetrics: (surface: bigint, metrics: ImpastoMetricsPayload) => void;
export const surfaceAttachScript: (
  surface: bigint,
  script: bigint,
  restoreFromSurfaceState: boolean
) => bigint;
export const surfaceDetachScript: (surface: bigint, keepSnapshot: boolean) => boolean;
export const surfaceEvictScript: (surface: bigint, keepSnapshot: boolean) => bigint;
export const surfaceExportState: (surface: bigint) => string | null;
export const surfaceImportState: (surface: bigint, snapshot: string | null) => void;
export const surfaceSnapshotTier: (surface: bigint) => number;
export const surfaceRequestFocus: (surface: bigint) => void;
export const surfaceInvalidate: (surface: bigint) => void;
export const surfaceRegisterPlatformViewNode: (
  surface: bigint,
  id: string,
  frameNode: Object
) => boolean;
export const surfaceUnregisterPlatformViewNode: (surface: bigint, id: string) => void;
export const surfaceBack: (surface: bigint) => void;
export const surfaceBackGesture: (surface: bigint, phase: number, value: number) => void;
export const surfaceSupportsHardwareTextures: (surface: bigint) => boolean;
export const surfacePublishExternalTexture: (
  surface: bigint,
  name: string,
  width: number,
  height: number,
  bytes: ArrayBuffer | Uint8Array | null,
  transformBits: number,
  aspect: number
) => void;
export const surfacePublishHardwareTexture: (
  surface: bigint,
  name: string,
  nativeBufferPtr: bigint,
  fenceFd: number,
  width: number,
  height: number,
  transformBits: number,
  aspect: number
) => boolean;
export const surfaceTextureGeometry: (
  surface: bigint,
  name: string,
  transformBits: number,
  aspect: number
) => void;
export const surfaceTextureRejected: (surface: bigint) => void;
export const surfaceSemanticsEnabled: (
  surface: bigint,
  enabled: boolean,
  autofill: boolean
) => void;
export const surfaceContextAction: (surface: bigint, kind: number, text?: string) => void;
export const closeSurface: (surface: bigint) => void;

// ScriptContext
export const createScriptContext: (
  runtime: bigint,
  config: ImpastoScriptConfig,
  callbacks: ImpastoScriptCallbacks
) => bigint;
export const prepareScriptContext: (script: bigint) => void;
export const runScriptGc: (script: bigint) => void;
export const scriptState: (script: bigint) => number;
export const closeScriptContext: (script: bigint) => void;

// Development
export const prepareDevelopment: (token: string, caches: string, verbose: boolean) => boolean;
export const startDevelopment: (surface: bigint, packageName: string) => number;
export const stopDevelopment: (surface: bigint) => void;
export const developmentFile: (surface: bigint, revision: bigint) => void;
