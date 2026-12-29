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
