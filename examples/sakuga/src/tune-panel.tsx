import {
  Text,
  View,
  type Child,
  type TextStyle,
  type ViewStyle,
} from "impasto";
import {
  clearAllFx,
  resetSakugaTune,
  sakugaTokens,
  sakugaTune,
  setSakugaTune,
  type SakugaThemeName,
} from "@impasto/sakuga";

const ACCENT_PRESETS = [
  { name: "Sakura", hex: "#ff5fa8" },
  { name: "Crimson", hex: "#ff3b30" },
  { name: "Cyan", hex: "#0ea5e9" },
  { name: "Violet", hex: "#8b5cf6" },
  { name: "Amber", hex: "#f59e0b" },
] as const;

const SCALE_PRESETS = [
  { label: "0.7x", value: 0.7 },
  { label: "1.0x", value: 1.0 },
  { label: "1.35x", value: 1.35 },
] as const;

const STIFFNESS_PRESETS = [
  { label: "Soft", value: 0.75 },
  { label: "Snap", value: 1.0 },
  { label: "Hyper", value: 1.4 },
] as const;

function pillStyle(active: boolean): ViewStyle {
  const tk = sakugaTokens();
  return {
    paddingTop: 5,
    paddingBottom: 5,
    paddingLeft: 11,
    paddingRight: 11,
    borderRadius: 999,
    borderWidth: 1.5,
    borderColor: active ? tk.ink : tk.soft,
    backgroundColor: active ? tk.ink : tk.card,
    cursor: "pointer",
  };
}

function pillTextStyle(active: boolean): TextStyle {
  const tk = sakugaTokens();
  return {
    fontSize: 12,
    fontWeight: 700,
    color: active ? tk.card : tk.ink,
  };
}

export function SakugaTunePanel(): Child {
  const setTheme = (theme: SakugaThemeName) => {
    setSakugaTune({ theme });
  };

  return (
    <View
      style={{
        flexDirection: "row",
        flexWrap: "wrap",
        alignItems: "center",
        gap: 14,
        paddingTop: 12,
        paddingBottom: 12,
        paddingLeft: 16,
        paddingRight: 16,
        borderRadius: 16,
        borderWidth: 1.5,
        borderColor: sakugaTokens().soft,
        backgroundColor: sakugaTokens().hoverBg,
      }}
    >
      {/* Theme switcher */}
      <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
        <Text
          style={{
            fontSize: 11.5,
            fontWeight: 700,
            color: sakugaTokens().dim,
          }}
          value="Theme"
        />
        <View
          role="button"
          accessibilityLabel="Classic Paper"
          onClick={() => setTheme("classic-paper")}
          style={pillStyle(sakugaTune().theme === "classic-paper")}
        >
          <Text
            style={pillTextStyle(sakugaTune().theme === "classic-paper")}
            value="Classic Paper"
          />
        </View>
        <View
          role="button"
          accessibilityLabel="Manga Ink"
          onClick={() => setTheme("manga-ink")}
          style={pillStyle(sakugaTune().theme === "manga-ink")}
        >
          <Text
            style={pillTextStyle(sakugaTune().theme === "manga-ink")}
            value="Manga Ink"
          />
        </View>
      </View>

      {/* Accent swatches */}
      <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
        <Text
          style={{
            fontSize: 11.5,
            fontWeight: 700,
            color: sakugaTokens().dim,
          }}
          value="Accent"
        />
        <Each of={ACCENT_PRESETS} key={(a) => a.hex}>
          {(preset) => (
            <View
              role="button"
              accessibilityLabel={`Accent ${preset().name}`}
              onClick={() => setSakugaTune({ accent: preset().hex })}
              style={{
                width: 22,
                height: 22,
                borderRadius: 11,
                backgroundColor: preset().hex,
                borderWidth: sakugaTune().accent.toLowerCase() === preset().hex ? 2.5 : 1.5,
                borderColor:
                  sakugaTune().accent.toLowerCase() === preset().hex
                    ? sakugaTokens().ink
                    : "transparent",
                cursor: "pointer",
              }}
            />
          )}
        </Each>
      </View>

      {/* FX scale */}
      <View style={{ flexDirection: "row", alignItems: "center", gap: 5 }}>
        <Text
          style={{
            fontSize: 11.5,
            fontWeight: 700,
            color: sakugaTokens().dim,
          }}
          value="FX"
        />
        <Each of={SCALE_PRESETS} key={(s) => s.label}>
          {(preset) => (
            <View
              role="button"
              accessibilityLabel={`FX scale ${preset().label}`}
              onClick={() => setSakugaTune({ fxScale: preset().value })}
              style={pillStyle(Math.abs(sakugaTune().fxScale - preset().value) < 0.05)}
            >
              <Text
                style={pillTextStyle(Math.abs(sakugaTune().fxScale - preset().value) < 0.05)}
                value={preset().label}
              />
            </View>
          )}
        </Each>
      </View>

      {/* Spring stiffness */}
      <View style={{ flexDirection: "row", alignItems: "center", gap: 5 }}>
        <Text
          style={{
            fontSize: 11.5,
            fontWeight: 700,
            color: sakugaTokens().dim,
          }}
          value="Spring"
        />
        <Each of={STIFFNESS_PRESETS} key={(s) => s.label}>
          {(preset) => (
            <View
              role="button"
              accessibilityLabel={`Stiffness ${preset().label}`}
              onClick={() => setSakugaTune({ stiffness: preset().value })}
              style={pillStyle(Math.abs(sakugaTune().stiffness - preset().value) < 0.05)}
            >
              <Text
                style={pillTextStyle(Math.abs(sakugaTune().stiffness - preset().value) < 0.05)}
                value={preset().label}
              />
            </View>
          )}
        </Each>
      </View>

      {/* Toggles: On 2s, Calm, Reset */}
      <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
        <View
          role="button"
          accessibilityLabel="Animate on twos"
          onClick={() => setSakugaTune({ onTwos: !sakugaTune().onTwos })}
          style={pillStyle(sakugaTune().onTwos)}
        >
          <Text
            style={pillTextStyle(sakugaTune().onTwos)}
            value={sakugaTune().onTwos ? "On 2s: ON" : "On 2s: OFF"}
          />
        </View>

        <View
          role="button"
          accessibilityLabel="Reduced motion preview"
          onClick={() => {
            const next = !sakugaTune().forceCalm;
            setSakugaTune({ forceCalm: next });
            if (next) clearAllFx();
          }}
          style={pillStyle(sakugaTune().forceCalm)}
        >
          <Text
            style={pillTextStyle(sakugaTune().forceCalm)}
            value={sakugaTune().forceCalm ? "Calm: ON" : "Calm: OFF"}
          />
        </View>

        <View
          role="button"
          accessibilityLabel="Reset Feel tuning"
          onClick={() => resetSakugaTune()}
          style={pillStyle(false)}
        >
          <Text style={pillTextStyle(false)} value="Reset" />
        </View>
      </View>
    </View>
  );
}
