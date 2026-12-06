import { clearImageCache, Image, prefetchImage, signal, Text, View } from "impasto";
import logoAsset from "../../assets/logo.png";
import { ActionButton, Card, Chip, MonoLabel, PageHeader, Section, usePalette } from "../components/chrome";

const FIT_MODES = ["cover", "contain", "fill", "none", "scale-down"] as const;
const TINT_OPTIONS = [
  { label: "None", value: undefined },
  { label: "Blue", value: "#0969da" },
  { label: "Green", value: "#1a7f37" },
  { label: "Amber", value: "#9a6700" },
] as const;

export function ImagesDemo() {
  const palette = usePalette();
  const fit = signal<(typeof FIT_MODES)[number]>("contain");
  const tintIndex = signal(0);
  const events = signal<readonly { id: number; text: string }[]>([]);
  const cacheNote = signal("Cache idle");
  let nextId = 1;

  const log = (text: string) => {
    const id = nextId++;
    events.update((list) => [{ id, text }, ...list].slice(0, 6));
  };

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="Images & Assets"
        subtitle="Bundled ImageAsset sizing, objectFit modes, tintColor, rounded borders, prefetchImage/clearImageCache, and load/error callbacks."
        badge="Graphics"
      />

      <Section title="objectFit Modes & Border Clipping">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
            <Each of={FIT_MODES}>
              {(mode) => (
                <Chip label={mode()} selected={fit() === mode()} onClick={() => fit.set(mode())} />
              )}
            </Each>
          </View>

          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 14, alignItems: "center" }}>
            <View style={{ gap: 6, alignItems: "center" }}>
              <Image
                source={logoAsset}
                objectFit={fit()}
                tintColor={TINT_OPTIONS[tintIndex()]?.value}
                onLoad={(e) => log(`loaded ${e.width}x${e.height}`)}
                onError={(e) => log(`error ${e.code}: ${e.message}`)}
                style={{
                  width: 180,
                  height: 96,
                  borderRadius: 14,
                  borderWidth: 1,
                  borderColor: palette().border,
                  backgroundColor: palette().surfaceAlt,
                }}
              />
              <Text style={{ fontSize: 11, color: palette().muted }}>Wide box (180x96)</Text>
            </View>

            <View style={{ gap: 6, alignItems: "center" }}>
              <Image
                source={logoAsset}
                objectFit={fit()}
                tintColor={TINT_OPTIONS[tintIndex()]?.value}
                style={{
                  width: 96,
                  height: 96,
                  borderRadius: 48,
                  borderWidth: 2,
                  borderColor: palette().accent,
                  backgroundColor: palette().surfaceAlt,
                }}
              />
              <Text style={{ fontSize: 11, color: palette().muted }}>Circle crop (96x96)</Text>
            </View>
          </View>
        </Card>
      </Section>

      <Section title="Tint Color & Cache Lifecycle">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
            <Each of={TINT_OPTIONS.map((t, idx) => ({ ...t, idx }))}>
              {(item) => (
                <Chip
                  label={`Tint: ${item().label}`}
                  selected={tintIndex() === item().idx}
                  onClick={() => tintIndex.set(item().idx)}
                />
              )}
            </Each>
          </View>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
            <ActionButton
              label="Prefetch Logo"
              variant="primary"
              onClick={() => {
                void prefetchImage(logoAsset.uri)
                  .then(() => {
                    cacheNote.set(`Prefetched ${logoAsset.uri}`);
                    log("prefetch ok");
                  })
                  .catch((err) => {
                    cacheNote.set(`Prefetch failed: ${String(err)}`);
                  });
              }}
            />
            <ActionButton
              label="Clear Memory Cache"
              onClick={() => {
                void clearImageCache("memory").then(() => {
                  cacheNote.set("Memory image cache cleared");
                  log("cleared memory cache");
                });
              }}
            />
          </View>
          <Text style={{ fontSize: 12, color: palette().muted }}>
            Asset metadata: {logoAsset.width}x{logoAsset.height} ({logoAsset.uri}) · {cacheNote()}
          </Text>
        </Card>
      </Section>

      <Section title="Image Event Log">
        <Card>
          <If
            when={events().length > 0}
            else={<Text style={{ fontSize: 12, color: palette().muted }}>No load events yet.</Text>}
          >
            <Each of={events()} key={(item) => item.id}>
              {(item) => <MonoLabel>{item().text}</MonoLabel>}
            </Each>
          </If>
        </Card>
      </Section>
    </View>
  );
}
