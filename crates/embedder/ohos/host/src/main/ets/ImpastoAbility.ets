import { AbilityConstant, Configuration, UIAbility, Want } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { ImpastoAbilityStage, mapOhosMemoryLevel } from './ImpastoAbilityStage';
import { ImpastoNativeBridge } from './NativeBridge';
import {
  ImpastoRuntime,
  ImpastoRuntimeOptions,
  ImpastoScriptContext,
} from './ImpastoRuntime';
import { ImpastoSurface, ImpastoSurfaceOptions } from './ImpastoSurface';
import { ImpastoWindow, ImpastoWindowLifecycle, ImpastoWindowOptions } from './ImpastoWindow';

const LOG_DOMAIN: number = 0xD001;
const LOG_TAG: string = 'ImpastoAbility';

export const IMPASTO_SURFACE_STORAGE_KEY: string = 'impastoSurface';
export const IMPASTO_WINDOW_STORAGE_KEY: string = 'impastoWindow';

export interface ImpastoAbilityOptions {
  renderer?: 'auto' | 'vulkan' | 'gles';
  script?: string;
  xcomponentId?: string;
  libraryName?: string;
  immersiveFullScreen?: boolean;
}

export class ImpastoAbility extends UIAbility {
  protected runtime: ImpastoRuntime | null = null;
  protected impastoWindow: ImpastoWindow | null = null;
  protected surface: ImpastoSurface | null = null;
  protected scriptContext: ImpastoScriptContext | null = null;
  private ownsRuntime: boolean = false;

  protected abilityOptions(): ImpastoAbilityOptions {
    return {};
  }

  protected entryPage(): string {
    return 'pages/Index';
  }

  protected registerPlugins(_runtime: ImpastoRuntime): void {
    // Subclasses override this to invoke GeneratedPluginRegistrant.registerAll(runtime).
  }

  onCreate(want: Want, _launchParam: AbilityConstant.LaunchParam): void {
    const options = this.abilityOptions();
    const devToken = this.extractWantString(want, 'impastoDevToken');
    const devVerbose = this.extractWantString(want, 'impastoDevVerbose') === '1';
    if (devToken !== undefined && devToken.length > 0) {
      ImpastoNativeBridge.prepareDevelopment(devToken, this.context.cacheDir, devVerbose);
    }

    const runtimeOptions: ImpastoRuntimeOptions = {
      renderer: options.renderer ?? this.parseRenderer(this.extractWantString(want, 'impastoRenderer')),
      documentDir: this.context.filesDir,
      cacheDir: this.context.cacheDir,
      downloadsDir: this.context.filesDir + '/downloads',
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

    const existingRuntime = ImpastoAbilityStage.peekSharedRuntime();
    if (existingRuntime !== null) {
      this.runtime = existingRuntime;
      this.ownsRuntime = false;
    } else {
      this.runtime = ImpastoAbilityStage.sharedRuntime(this.context, runtimeOptions);
      this.ownsRuntime = false;
    }
    this.registerPlugins(this.runtime);

    const windowOptions: ImpastoWindowOptions = {
      immersiveFullScreen: options.immersiveFullScreen ?? true,
    };
    this.impastoWindow = this.runtime.createWindow(this.context, windowOptions);

    const surfaceOptions: ImpastoSurfaceOptions = {
      xcomponentId: options.xcomponentId,
      libraryName: options.libraryName,
    };
    this.surface = this.impastoWindow.createSurface(surfaceOptions);

    const surface = this.surface;
    const scriptContext = this.runtime.createScriptContext({
      script: options.script ?? this.extractWantString(want, 'impastoScript'),
      launchUrl: this.extractLaunchUrl(want),
    });
    this.scriptContext = scriptContext;
    scriptContext.prepare().then(() => {
      if (
        this.surface !== surface ||
        this.scriptContext !== scriptContext ||
        surface.nativeHandle === 0n ||
        scriptContext.nativeHandle === 0n
      ) {
        return;
      }
      const generation = surface.attachScript(scriptContext, true);
      if (generation === 0n) {
        hilog.error(LOG_DOMAIN, LOG_TAG, 'Impasto failed to attach prepared script context');
      }
    }).catch((err: Error) => {
      hilog.error(LOG_DOMAIN, LOG_TAG, 'Impasto script prepare failed: %{public}s', err?.message ?? String(err));
    });

    if (devToken !== undefined && devToken.length > 0) {
      const bundleName = this.context.applicationInfo?.name ?? 'impasto.app';
      this.surface.startDevelopment(bundleName);
    }
  }

  onNewWant(want: Want, _launchParam: AbilityConstant.LaunchParam): void {
    const url = this.extractLaunchUrl(want);
    if (url !== undefined) {
      this.impastoWindow?.openUrl(url);
    }
  }

  onWindowStageCreate(windowStage: window.WindowStage): void {
    const storage = new LocalStorage();
    if (this.surface !== null) {
      storage.setOrCreate(IMPASTO_SURFACE_STORAGE_KEY, this.surface);
    }
    if (this.impastoWindow !== null) {
      storage.setOrCreate(IMPASTO_WINDOW_STORAGE_KEY, this.impastoWindow);
    }
    windowStage.getMainWindow((err, win) => {
      if (!err && win !== undefined) {
        this.impastoWindow?.attachWindow(win);
      }
    });
    try {
      windowStage.loadContent(this.entryPage(), storage);
    } catch {
      // Ignore loadContent errors during ability teardown.
    }
  }

  onForeground(): void {
    this.impastoWindow?.setLifecycle(ImpastoWindowLifecycle.Resumed);
  }

  onBackground(): void {
    this.impastoWindow?.setLifecycle(ImpastoWindowLifecycle.Hidden);
  }

  onMemoryLevel(level: AbilityConstant.MemoryLevel): void {
    this.runtime?.trimMemory(mapOhosMemoryLevel(level));
  }

  onConfigurationUpdate(newConfig: Configuration): void {
    this.impastoWindow?.onConfigurationUpdate(newConfig);
  }

  onBackPressed(): boolean {
    // UIAbility.onBackPressed only selects move-to-background (true) vs destroy (false);
    // in-app back interception belongs in the @Entry page's onBackPress().
    return true;
  }

  onDestroy(): void {
    this.surface?.close();
    this.surface = null;
    this.impastoWindow?.close();
    this.impastoWindow = null;
    this.scriptContext?.close();
    this.scriptContext = null;
    if (this.ownsRuntime) {
      this.runtime?.close();
    }
    this.runtime = null;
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
