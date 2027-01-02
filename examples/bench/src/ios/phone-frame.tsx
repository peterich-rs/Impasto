import { cleanup, effect, Text, untracked, View, type Child } from "impasto";
import { bindMotion, motionValue, play, spring } from "impasto/motion";
import { registerTarget } from "./gestures";
import type { BenchPalette } from "./theme";
import type { IosSceneMeta } from "./types";

/**
 * Miniature iPhone bezel tile rendered inside the 3x4 Overview matrix,
 * matching the visual rhythm of @purcelldev's "Types of iOS Layouts".
 */
export function PhoneFrameTile(props: {
  meta: IosSceneMeta;
  active: boolean;
  palette: BenchPalette;
  onSelect: () => void;
}): Child {
  const ringScale = motionValue(1);
  let anim: { stop(): void } | null = null;

  effect(() => {
    anim?.stop();
    anim = play(spring(ringScale, props.active ? 1.03 : 1, { stiffness: 360, damping: 24 }));
  });

  cleanup(() => {
    anim?.stop();
    ringScale.dispose();
  });

  const Preview = untracked(() => props.meta.MiniPreview);

  return (
    <View
      ref={(node) => {
        if (node) bindMotion(node, { scale: ringScale });
        registerTarget(`overview-card-${props.meta.id}`, node);
      }}
      testID={`overview-card-${props.meta.id}`}
      focusable
      role="button"
      accessibilityLabel={`${props.meta.title} (${props.meta.swiftUiApi})`}
      onClick={props.onSelect}
      style={{
        flex: 1,
        minWidth: 0,
        borderRadius: 16,
        cornerSmoothing: true,
        padding: 10,
        backgroundColor: props.palette.card,
        borderWidth: props.active ? 2 : 0.75,
        borderColor: props.active ? props.meta.accent : props.palette.border,
        alignItems: "center",
        gap: 6,
      }}
    >
      {/* Miniature iPhone frame */}
      <View
        style={{
          width: 74,
          height: 112,
          borderRadius: 14,
          borderWidth: 1.5,
          borderColor: props.active ? props.meta.accent : props.palette.border,
          backgroundColor: props.palette.surface,
          overflow: "hidden",
        }}
      >
        {/* Dynamic Island notch */}
        <View style={{ alignItems: "center", paddingTop: 4 }}>
          <View
            style={{
              width: 20,
              height: 4,
              borderRadius: 2,
              backgroundColor: props.palette.ink,
              opacity: 0.75,
            }}
          />
        </View>
        <View style={{ flex: 1 }}>
          <Preview active={props.active} />
        </View>
      </View>

      <View style={{ alignItems: "center", gap: 1 }}>
        <Text style={{ fontSize: 12, fontWeight: "700", color: props.palette.ink }}>
          {props.meta.title}
        </Text>
        <Text style={{ fontSize: 10, fontWeight: "500", color: props.palette.inkMuted }}>
          {props.meta.swiftUiApi}
        </Text>
      </View>
    </View>
  );
}
