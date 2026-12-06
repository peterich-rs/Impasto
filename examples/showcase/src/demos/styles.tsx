import { signal, Text, View } from "impasto";
import { ActionButton, Card, Chip, PageHeader, Section, usePalette } from "../components/chrome";

const SWATCH_CLASSES = [
  "bg-red-500",
  "bg-orange-500",
  "bg-amber-500",
  "bg-emerald-500",
  "bg-cyan-500",
  "bg-blue-500",
  "bg-indigo-500",
  "bg-rose-500",
] as const;

export function StylesDemo() {
  const palette = usePalette();
  const transformed = signal(false);
  const filterMode = signal<"none" | "grayscale(100%)" | "sepia(85%)" | "blur(3px)">("none");
  const disabledDemo = signal(false);
  const activeClicks = signal(0);

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="Styles & Tailwind v4"
        subtitle="Corners, per-side borders, outer box shadows, CSS gradients, transforms, filters, backdrop blur, blend modes, and utility states."
        badge="Styling"
      />

      <Section title="Corners & Per-Side Borders">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 12 }}>
            <View
              style={{
                width: 96,
                height: 64,
                backgroundColor: palette().surfaceAlt,
                borderTopLeftRadius: 20,
                borderBottomRightRadius: 20,
                borderTopRightRadius: 4,
                borderBottomLeftRadius: 4,
                borderWidth: 1,
                borderColor: palette().accent,
                cornerSmoothing: true,
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <Text style={{ fontSize: 11, color: palette().text }}>Per-Corner</Text>
            </View>
            <View
              style={{
                width: 96,
                height: 64,
                backgroundColor: palette().surfaceAlt,
                borderRadius: 10,
                borderTopWidth: 4,
                borderLeftWidth: 2,
                borderRightWidth: 2,
                borderBottomWidth: 1,
                borderTopColor: "#0969da",
                borderLeftColor: "#1a7f37",
                borderRightColor: "#9a6700",
                borderBottomColor: "#cf222e",
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <Text style={{ fontSize: 11, color: palette().text }}>Per-Side</Text>
            </View>
            <View
              style={{
                width: 112,
                height: 64,
                backgroundColor: palette().surface,
                borderRadius: 12,
                borderWidth: 1,
                borderColor: palette().border,
                boxShadow: "0px 8px 18px rgba(15, 23, 42, 0.22)",
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <Text style={{ fontSize: 11, color: palette().text }}>Outer Shadow</Text>
            </View>
          </View>
        </Card>
      </Section>

      <Section
        title="Gradients Over Solid & Translucent Bases"
        description="Linear, radial, repeating-radial, and conic gradients including translucent composite stops."
      >
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 12 }}>
            <View
              style={{
                width: 124,
                height: 72,
                borderRadius: 10,
                padding: 8,
                justifyContent: "flex-end",
                backgroundImage: "linear-gradient(135deg, #0969da 0%, #38bdf8 100%)",
              }}
            >
              <Text style={{ fontSize: 11, fontWeight: "600", color: "#ffffff" }}>Linear</Text>
            </View>
            <View
              style={{
                width: 124,
                height: 72,
                borderRadius: 10,
                padding: 8,
                justifyContent: "flex-end",
                backgroundColor: "#ffffff",
                backgroundImage:
                  "radial-gradient(closest-side at 25% 35%, rgba(239, 68, 68, 0.85) 0%, rgba(59, 130, 246, 0.45) 100%)",
              }}
            >
              <Text style={{ fontSize: 11, fontWeight: "600", color: "#111827" }}>
                Radial + Base
              </Text>
            </View>
            <View
              style={{
                width: 124,
                height: 72,
                borderRadius: 10,
                padding: 8,
                justifyContent: "flex-end",
                backgroundImage:
                  "radial-gradient(closest-side, #1d4ed8 0%, #60a5fa 50%, #1e3a8a 100%)",
              }}
            >
              <Text style={{ fontSize: 11, fontWeight: "600", color: "#ffffff" }}>
                Multi-Stop Radial
              </Text>
            </View>
            <View
              style={{
                width: 124,
                height: 72,
                borderRadius: 10,
                padding: 8,
                justifyContent: "flex-end",
                backgroundImage:
                  "conic-gradient(from 45deg, #0969da, #22c55e, #f59e0b, #ef4444, #0969da)",
              }}
            >
              <Text style={{ fontSize: 11, fontWeight: "600", color: "#ffffff" }}>Conic</Text>
            </View>
          </View>
        </Card>
      </Section>

      <Section title="Transforms, Filters, Backdrop Blur & Blend Modes">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
            <Chip
              label={transformed() ? "Reset Transform" : "Apply Transform"}
              selected={transformed()}
              onClick={() => transformed.update((v) => !v)}
            />
            <Each of={["none", "grayscale(100%)", "sepia(85%)", "blur(3px)"] as const}>
              {(mode) => (
                <Chip
                  label={mode() === "none" ? "No Filter" : mode()}
                  selected={filterMode() === mode()}
                  onClick={() => filterMode.set(mode())}
                />
              )}
            </Each>
          </View>

          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 16, alignItems: "center" }}>
            <View
              style={{
                width: 120,
                height: 76,
                borderRadius: 10,
                backgroundColor: palette().accent,
                alignItems: "center",
                justifyContent: "center",
                transformOrigin: "center center",
                translate: transformed() ? "10px -4px" : "0px 0px",
                rotate: transformed() ? 6 : 0,
                scale: transformed() ? 1.06 : 1,
              }}
            >
              <Text style={{ fontSize: 12, fontWeight: "600", color: "#ffffff" }}>
                2D Transform
              </Text>
            </View>

            <View
              style={{
                width: 140,
                height: 76,
                borderRadius: 10,
                overflow: "hidden",
                backgroundImage: "linear-gradient(135deg, #f97316, #ec4899, #6366f1)",
                alignItems: "center",
                justifyContent: "center",
                filter: filterMode(),
              }}
            >
              <View
                style={{
                  paddingHorizontal: 10,
                  paddingVertical: 6,
                  borderRadius: 6,
                  backgroundColor: "rgba(255, 255, 255, 0.35)",
                  backdropFilter: "blur(8px)",
                }}
              >
                <Text style={{ fontSize: 11, fontWeight: "600", color: "#111827" }}>
                  Backdrop Blur
                </Text>
              </View>
            </View>

            <View
              style={{
                width: 120,
                height: 76,
                borderRadius: 10,
                backgroundColor: "#e2e8f0",
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <View
                style={{
                  width: 48,
                  height: 48,
                  borderRadius: 24,
                  backgroundColor: "#0969da",
                  mixBlendMode: "multiply",
                  translate: "-12px 0px",
                }}
              />
              <View
                style={{
                  position: "absolute",
                  width: 48,
                  height: 48,
                  borderRadius: 24,
                  backgroundColor: "#f59e0b",
                  mixBlendMode: "screen",
                  translate: "14px 0px",
                }}
              />
            </View>
          </View>
        </Card>
      </Section>

      <Section title="Tailwind Utilities & Positional / State Variants">
        <Card>
          <View class="flex-row flex-wrap gap-2">
            <Each of={SWATCH_CLASSES}>
              {(cls) => <View class={`w-8 h-8 rounded-md ${cls()}`} />}
            </Each>
          </View>

          <View class="flex-row flex-wrap gap-1.5">
            {[0, 1, 2, 3, 4, 5].map((idx) => (
              <View class="px-3 py-1.5 rounded bg-neutral-200 dark:bg-neutral-800 odd:bg-blue-100 dark:odd:bg-blue-900 first:rounded-l-xl last:rounded-r-xl">
                <Text class="text-xs font-medium text-neutral-900 dark:text-neutral-100">
                  Item {idx}
                </Text>
              </View>
            ))}
          </View>

          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 10, alignItems: "center" }}>
            <View
              role="button"
              focusable={!disabledDemo()}
              accessibilityLabel="Interactive Tailwind Button"
              state={{ disabled: disabledDemo() }}
              onClick={() => {
                if (!disabledDemo()) activeClicks.update((n) => n + 1);
              }}
              class="px-4 py-2 rounded-lg bg-blue-600 hover:bg-blue-500 active:bg-blue-700 disabled:opacity-40"
            >
              <Text class="text-xs font-semibold text-white">
                State Button ({activeClicks()})
              </Text>
            </View>

            <ActionButton
              label={disabledDemo() ? "Enable State Button" : "Disable State Button"}
              onClick={() => disabledDemo.update((d) => !d)}
            />
          </View>
        </Card>
      </Section>
    </View>
  );
}
