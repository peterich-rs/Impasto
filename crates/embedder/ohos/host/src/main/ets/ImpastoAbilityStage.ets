import { AbilityConstant, AbilityStage, common } from '@kit.AbilityKit';
import {
  ImpastoMemoryPressureLevel,
  ImpastoRuntime,
  ImpastoRuntimeOptions,
} from './ImpastoRuntime';

export function mapOhosMemoryLevel(level: AbilityConstant.MemoryLevel): ImpastoMemoryPressureLevel {
  if (level === AbilityConstant.MemoryLevel.MEMORY_LEVEL_CRITICAL) {
    return ImpastoMemoryPressureLevel.Critical;
  }
  if (level === AbilityConstant.MemoryLevel.MEMORY_LEVEL_LOW) {
    return ImpastoMemoryPressureLevel.Background;
  }
  return ImpastoMemoryPressureLevel.Moderate;
}

export class ImpastoAbilityStage extends AbilityStage {
  private static processRuntime: ImpastoRuntime | null = null;

  static sharedRuntime(
    context: common.Context,
    options?: ImpastoRuntimeOptions,
    configure?: (runtime: ImpastoRuntime) => void
  ): ImpastoRuntime {
    if (
      ImpastoAbilityStage.processRuntime === null ||
      ImpastoAbilityStage.processRuntime.isClosed
    ) {
      const runtime = ImpastoRuntime.create(context.getApplicationContext(), options);
      configure?.(runtime);
      ImpastoAbilityStage.processRuntime = runtime;
    }
    return ImpastoAbilityStage.processRuntime;
  }

  static peekSharedRuntime(): ImpastoRuntime | null {
    if (
      ImpastoAbilityStage.processRuntime !== null &&
      !ImpastoAbilityStage.processRuntime.isClosed
    ) {
      return ImpastoAbilityStage.processRuntime;
    }
    return null;
  }

  static closeSharedRuntime(): void {
    ImpastoAbilityStage.processRuntime?.close();
    ImpastoAbilityStage.processRuntime = null;
  }

  protected runtimeOptions(): ImpastoRuntimeOptions {
    return {};
  }

  protected registerPlugins(_runtime: ImpastoRuntime): void {
    // Subclasses override this to register process-wide plugins on the shared runtime.
  }

  onCreate(): void {
    ImpastoAbilityStage.sharedRuntime(this.context, this.runtimeOptions(), (runtime) => {
      this.registerPlugins(runtime);
    });
  }

  onMemoryLevel(level: AbilityConstant.MemoryLevel): void {
    ImpastoAbilityStage.peekSharedRuntime()?.trimMemory(mapOhosMemoryLevel(level));
  }

  onDestroy(): void {
    ImpastoAbilityStage.closeSharedRuntime();
  }
}
