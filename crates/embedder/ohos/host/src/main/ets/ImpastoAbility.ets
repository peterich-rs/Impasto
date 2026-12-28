import { AbilityConstant, Configuration, UIAbility, Want } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { ImpastoHost, ImpastoHostOptions } from './ImpastoHost';

export const IMPASTO_HOST_STORAGE_KEY: string = 'impastoHost';

export class ImpastoAbility extends UIAbility {
  protected host: ImpastoHost | null = null;

  protected hostOptions(): ImpastoHostOptions {
    return {};
  }

  protected entryPage(): string {
    return 'pages/Index';
  }

  protected registerPlugins(): void {
    // Subclasses override this to invoke GeneratedPluginRegistrant.registerAll().
  }

  onCreate(want: Want, _launchParam: AbilityConstant.LaunchParam): void {
    this.registerPlugins();
    const options = this.hostOptions();
    this.host = new ImpastoHost(this.context, options);
    this.host.start(want, options);
  }

  onNewWant(want: Want, _launchParam: AbilityConstant.LaunchParam): void {
    this.host?.onNewWant(want);
  }

  onWindowStageCreate(windowStage: window.WindowStage): void {
    const storage = new LocalStorage();
    if (this.host !== null) {
      storage.setOrCreate(IMPASTO_HOST_STORAGE_KEY, this.host);
    }
    windowStage.getMainWindow((err, win) => {
      if (!err && win !== undefined) {
        this.host?.attachWindow(win);
      }
    });
    try {
      windowStage.loadContent(this.entryPage(), storage);
    } catch {
      // Ignore loadContent errors during ability teardown.
    }
  }

  onForeground(): void {
    this.host?.onForeground();
  }

  onBackground(): void {
    this.host?.onBackground();
  }

  onMemoryLevel(_level: AbilityConstant.MemoryLevel): void {
    this.host?.onMemoryLevel();
  }

  onConfigurationUpdate(newConfig: Configuration): void {
    this.host?.onConfigurationUpdate(newConfig);
  }

  onBackPressed(): boolean {
    // UIAbility.onBackPressed only selects move-to-background (true) vs destroy (false);
    // in-app back interception belongs in the @Entry page's onBackPress().
    return true;
  }

  onDestroy(): void {
    this.host?.destroy();
    this.host = null;
  }
}
