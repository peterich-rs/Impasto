import { createMemo, createRenderEffect, createSignal, onCleanup, Show, splitProps } from "solid-js";
import {
  Image as ImageLeaf, scene, timing,
  type AnimationHandle, type ImageProps as ImageLeafProps, type NodeHandle, type UIChildren, type ViewStyle,
} from "@impasto/solid-renderer";
import type { ViewProps } from "./props.ts";
import { StyledView } from "./View.tsx";

type Replacement = NonNullable<ImageLeafProps["source"]> | (() => UIChildren);

export type ImageProps = ImageLeafProps & Omit<ViewProps, "children"> & {
  placeholder?: Replacement;
  fallback?: Replacement;
  fadeDurationMs?: number;
  /** The measured image box. With display states this is the containing view. */
  ref?: ImageLeafProps["ref"];
};

const fill = { position: "absolute", left: 0, top: 0, width: "100%", height: "100%" } as const;

function ReplacementImage(props: { content: Replacement }) {
  return (
    <StyledView componentStyle={fill} pointerEvents="none">
      {typeof props.content === "function" ? props.content() : (
        <ImageLeaf source={props.content} style={{ width: "100%", height: "100%", objectFit: "cover" }} />
      )}
    </StyledView>
  );
}

/** A source with display states. Simple images can use the renderer's leaf directly. */
export function Image(props: ImageProps): NodeHandle {
  const [outcome, setOutcome] = createSignal<{ source: string; loaded: boolean }>();
  const source = () => typeof props.source === "object" ? props.source.uri : props.source ?? "";
  const current = () => {
    const result = outcome();
    return result?.source === source() ? result : undefined;
  };
  const replacement = () => current()?.loaded ? undefined
    : current() ? props.fallback : props.placeholder;
  let leaf = 0;
  let animation: AnimationHandle | undefined;
  onCleanup(() => animation?.cancel());

  const reduceMotion = () => !!scene.settings?.().reduceMotion;
  const fadeMs = () => {
    const duration = props.fadeDurationMs ?? 0;
    return !reduceMotion() && Number.isFinite(duration) && duration > 0 ? duration : 0;
  };
  const [image, box] = splitProps(props, [
    "source", "intrinsicSize", "alt", "required", "tintColor", "nineSlice",
    "onLoad", "onError", "placeholder", "fallback", "fadeDurationMs", "ref",
  ]);
  const simpleKeys = new Set(["style", "class", "classList"]);
  if (!("placeholder" in props || "fallback" in props || "fadeDurationMs" in props)
    && Object.keys(box).every(key => simpleKeys.has(key))) {
    return <ImageLeaf {...props} />;
  }
  const styles = createMemo(() => {
    const outer: ViewStyle[] = [];
    const inner: ViewStyle[] = [];
    for (const style of [props.style].flat()) {
      if (!style) continue;
      const { objectFit, tintColor, nineSlice, ...authored } = style;
      outer.push(authored);
      inner.push({
        ...(Object.hasOwn(style, "objectFit") ? { objectFit } : {}),
        ...(Object.hasOwn(style, "tintColor") ? { tintColor } : {}),
        ...(Object.hasOwn(style, "nineSlice") ? { nineSlice } : {}),
      });
    }
    return { outer, inner };
  });
  const imageClass = (className: string) => /(?:^|:)object-(?:cover|contain)$/.test(className);
  createRenderEffect(source, () => {
    animation?.cancel();
    if (leaf) scene.clearStyle(leaf, ["opacity"]);
    setOutcome(undefined);
  });

  return (
    <StyledView {...box} componentStyle={{ position: "relative" }} style={styles().outer} ref={image.ref}>
      <ImageLeaf
        source={image.source}
        intrinsicSize={image.intrinsicSize}
        alt={image.alt}
        required={image.required}
        tintColor={image.tintColor}
        nineSlice={image.nineSlice}
        class={box.class?.split(/\s+/).filter(imageClass).join(" ")}
        classList={Object.fromEntries(Object.entries(box.classList ?? {}).filter(([name]) => imageClass(name)))}
        style={[
          { flexGrow: 1, alignSelf: "stretch" },
          ...styles().inner,
          { opacity: !current()?.loaded && fadeMs() > 0 ? 0 : 1 },
        ]}
        ref={node => { leaf = node ?? 0; }}
        onLoad={(event) => {
          animation?.cancel();
          const durationMs = fadeMs();
          if (leaf && durationMs > 0) {
            animation = timing({ id: leaf, prop: "opacity", from: 0, to: 1, durationMs });
          }
          setOutcome({ source: event.source, loaded: true });
          props.onLoad?.(event);
        }}
        onError={(event) => {
          animation?.cancel();
          setOutcome({ source: event.source, loaded: false });
          props.onError?.(event);
        }}
      />
      <Show when={replacement()} keyed>{content => <ReplacementImage content={content} />}</Show>
    </StyledView>
  );
}
