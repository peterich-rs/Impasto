import { createMemo, createRenderEffect } from "solid-js";

import type { NodeRef } from "../src/jsx.ts";
import type { StyleProps, ViewStyle } from "../src/style.ts";
import type { Node, SceneOptions } from "../src/tree.ts";
import { scene } from "./scene.ts";
import { bindNodeRef } from "./ref.ts";
import { bindStyleTo } from "./style.ts";

let options: SceneOptions;

export function bindImage(next: SceneOptions): void {
  options = next;
}

/** Dimensions and density variants extracted from an imported bitmap. */
export type ImageAsset = {
  readonly uri: string;
  readonly width: number;
  readonly height: number;
  readonly scales: readonly number[];
};

export type ImageLoadEvent = Readonly<{ source: string; width: number; height: number }>;
export type ImageErrorCode =
  | "missing"
  | "network"
  | "decode"
  | "too-large"
  | "unsupported"
  | "unauthorized"
  | "cancelled"
  | "provider"
  | "load";
export type ImageCacheScope = "memory" | "disk" | "all";
export type ImageErrorEvent = Readonly<{ source: string; code: ImageErrorCode; message: string }>;

let nextPrefetchToken = 1;

export function prefetchImage(
  source: string | ImageAsset,
  options?: { signal?: AbortSignal },
): Promise<void> {
  const uri = typeof source === "object" ? source.uri : source;
  if (!uri) {
    return Promise.reject(new Error("Image source is empty (unsupported)"));
  }
  if (options?.signal?.aborted) {
    return Promise.reject(new Error("Image prefetch cancelled"));
  }
  if (typeof scene.prefetchImage !== "function") {
    return Promise.reject(new Error("prefetchImage is not linked"));
  }
  const token = nextPrefetchToken++;
  return new Promise<void>((resolve, reject) => {
    let settled = false;
    const finish = (fn: () => void) => {
      if (settled) return;
      settled = true;
      options?.signal?.removeEventListener?.("abort", onAbort);
      fn();
    };
    const onAbort = () => {
      scene.cancelImagePrefetch(uri, token);
      finish(() => reject(new Error("Image prefetch cancelled")));
    };
    options?.signal?.addEventListener?.("abort", onAbort, { once: true });
    scene.prefetchImage(uri, token, (ok, code, message) => {
      if (ok) finish(resolve);
      else finish(() => reject(new Error(message ? `${code ?? "load"}: ${message}` : (code ?? "load"))));
    });
  });
}

export function clearImageCache(scope: ImageCacheScope = "all"): Promise<void> {
  if (typeof scene.clearImageCache !== "function") {
    return Promise.reject(new Error("clearImageCache is not linked"));
  }
  return new Promise<void>((resolve) => {
    scene.clearImageCache(scope, resolve);
  });
}

export type ImageProps = StyleProps & {
  ref?: NodeRef;
  source?: string | ImageAsset;
  intrinsicSize?: { width: number; height: number };
  alt?: string;
  required?: boolean;
  tintColor?: ViewStyle["tintColor"];
  /** Source-pixel insets. Takes precedence over objectFit. */
  nineSlice?: ViewStyle["nineSlice"];
  /** The original image dimensions in pixels, after applying its display orientation. */
  onLoad?: (event: ImageLoadEvent) => void;
  onError?: (event: ImageErrorEvent) => void;
};

type ImageSource = [ImageProps["source"], ImageProps["intrinsicSize"], ImageProps["alt"]];

export function bindImageSource(node: Node, read: () => ImageSource, required?: boolean): void {
  let labeled = false;
  createRenderEffect(
    () => {
      const [source, size, alt] = read();
      const asset = typeof source === "object" ? source : undefined;
      return {
        uri: asset?.uri ?? (typeof source === "string" ? source : ""),
        width: size?.width ?? asset?.width,
        height: size?.height ?? asset?.height,
        alt,
      };
    },
    ({ uri, width, height, alt }) => {
      scene.setImage(node, uri, width, height, required);
      required = undefined;
      if (alt || labeled) scene.setSemantics(node, 3, alt || undefined);
      labeled = !!alt;
    },
  );
}

/** An image leaf. Author size lives on `style`; `intrinsicSize` is only the measure fallback. */
export function Image(props: ImageProps): Node {
  const node = options.createElement("image", {
    source: typeof props.source === "object" ? props.source.uri : props.source ?? "",
    required: props.required === true,
  });
  bindNodeRef(node, () => props.ref);
  bindStyleTo(options.styles, node, {
    get class() { return props.class; },
    get classList() { return props.classList; },
    get style() {
      const tint = props.tintColor;
      const nineSlice = props.nineSlice;
      return tint === undefined && nineSlice === undefined ? props.style
        : [...[props.style].flat(), { tintColor: tint, nineSlice }];
    },
  });
  bindImageSource(node, () => [props.source, props.intrinsicSize, props.alt]);
  const observedSource = createMemo(() => {
    if (!props.onLoad && !props.onError) return "";
    const source = props.source;
    return typeof source === "object" ? source.uri : source ?? "";
  });
  createRenderEffect(observedSource, (source) => {
    if (!source) return;
    scene.observeImage(node, source, (event) => {
      if (observedSource() !== event.source) return;
      if ("code" in event) props.onError?.(event);
      else props.onLoad?.(event);
    });
    return () => scene.observeImage(node);
  });
  return node;
}
