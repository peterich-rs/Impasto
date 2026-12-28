import type { common } from '@kit.AbilityKit';
import type { FrameNode, UIContext } from '@kit.ArkUI';

export interface PlatformViewPlacement {
  id: string;
  kind: string;
  rect: number[];
  clip: number[];
  width: number;
  height: number;
  transform: number[];
  rounded: boolean;
  interactive: boolean;
}

export interface PlatformViewFactory {
  readonly kind: string;
  createNode(uiContext: UIContext, id: string, placement: PlatformViewPlacement): FrameNode | null;
  updateNode?(node: FrameNode, placement: PlatformViewPlacement): void;
  disposeNode?(id: string): void;
}

export interface ImpastoPluginHostContext {
  readonly abilityContext: common.UIAbilityContext;
  emitEvent(topic: string, payload: string): boolean;
  supportsHardwareTextures(): boolean;
  publishExternalTexture(
    name: string,
    width: number,
    height: number,
    bytes: ArrayBuffer | Uint8Array | null,
    transformBits?: number,
    aspect?: number
  ): void;
  publishHardwareTexture(
    name: string,
    nativeBufferPtr: bigint,
    fenceFd: number,
    width: number,
    height: number,
    transformBits?: number,
    aspect?: number
  ): boolean;
  registerPlatformViewFactory(factory: PlatformViewFactory): void;
}

export interface ImpastoOhosPlugin {
  readonly prefix: string;
  onAttach?(context: ImpastoPluginHostContext): void;
  onDetach?(): void;
  handleRequest(
    operation: string,
    payload: string,
    context: ImpastoPluginHostContext
  ): Promise<string | null>;
}

export class ImpastoPluginRegistry {
  private static readonly plugins: Map<string, ImpastoOhosPlugin> = new Map();
  private static readonly viewFactories: Map<string, PlatformViewFactory> = new Map();

  static register(plugin: ImpastoOhosPlugin): void {
    ImpastoPluginRegistry.plugins.set(plugin.prefix, plugin);
  }

  static registerPlatformViewFactory(factory: PlatformViewFactory): void {
    ImpastoPluginRegistry.viewFactories.set(factory.kind, factory);
  }

  static allPlugins(): ImpastoOhosPlugin[] {
    return Array.from(ImpastoPluginRegistry.plugins.values());
  }

  static findPlugin(operation: string): ImpastoOhosPlugin | undefined {
    let matched: ImpastoOhosPlugin | undefined = undefined;
    ImpastoPluginRegistry.plugins.forEach((plugin: ImpastoOhosPlugin, prefix: string) => {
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

  static findViewFactory(kind: string): PlatformViewFactory | undefined {
    return ImpastoPluginRegistry.viewFactories.get(kind);
  }
}

export function registerImpastoPlugin(plugin: ImpastoOhosPlugin): void {
  ImpastoPluginRegistry.register(plugin);
}
