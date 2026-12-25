import { Scroll, Text, View, type Child } from "impasto";
import {
  HairlineDivider,
  Input,
  InsetCard,
  Slider,
  Stepper,
  Switch,
} from "@impasto/glisse";
import { registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor } from "../theme";
import { ActionPill, StatusTag } from "../widgets";

export function FormScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());
  const endpointValid = () => props.store.formEndpoint().startsWith("https://");

  return (
    <View style={{ flex: 1, backgroundColor: pal().bg }}>
      <View
        style={{
          paddingHorizontal: 14,
          paddingVertical: 10,
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          backgroundColor: pal().surface,
          borderBottomWidth: 0.5,
          borderColor: pal().border,
        }}
      >
        <View>
          <Text style={{ fontSize: 18, fontWeight: "700", color: pal().ink }}>Settings Form</Text>
          <Text style={{ fontSize: 11, color: pal().inkMuted }}>
            {`Theme: ${props.store.theme()} · Airplane: ${props.store.formAirplane() ? "On" : "Off"} · ${props.store.formRefreshHz()}Hz`}
          </Text>
        </View>
        <ActionPill
          testID="form-back-to-bento-btn"
          label="← Back to Bento"
          accent={pal().purple}
          palette={pal()}
          filled
          onPress={() => props.store.navigate("bento")}
        />
      </View>

      <Scroll style={{ flex: 1, padding: 14 }}>
        <View style={{ gap: 14, paddingBottom: 36 }}>
          {/* Group 1: Connectivity (Parent toggle disables Wi-Fi child row) */}
          <View style={{ gap: 6 }}>
            <Text style={{ fontSize: 11, fontWeight: "700", color: pal().inkMuted, paddingHorizontal: 6 }}>
              CONNECTIVITY
            </Text>
            <InsetCard style={{ overflow: "hidden" }}>
              <View
                ref={(n) => registerTarget("form-switch-airplane", n)}
                testID="form-switch-airplane"
                focusable
                role="button"
                accessibilityLabel="Airplane Mode"
                onClick={() => props.store.formAirplane.update((v) => !v)}
                style={{
                  flexDirection: "row",
                  alignItems: "center",
                  justifyContent: "space-between",
                  paddingHorizontal: 14,
                  paddingVertical: 11,
                }}
              >
                <View style={{ gap: 1 }}>
                  <Text style={{ fontSize: 14, fontWeight: "600", color: pal().ink }}>Airplane Mode</Text>
                  <Text style={{ fontSize: 11, color: pal().inkMuted }}>Disables dependent Wi-Fi controls</Text>
                </View>
                <Switch
                  checked={props.store.formAirplane()}
                  onCheckedChange={(v) => props.store.formAirplane.set(v)}
                />
              </View>
              <HairlineDivider />
              <View
                style={{
                  flexDirection: "row",
                  alignItems: "center",
                  justifyContent: "space-between",
                  paddingHorizontal: 14,
                  paddingVertical: 11,
                  opacity: props.store.formAirplane() ? 0.45 : 1,
                }}
              >
                <Text style={{ fontSize: 14, fontWeight: "600", color: pal().ink }}>Wi-Fi Sync</Text>
                <Switch
                  disabled={props.store.formAirplane()}
                  checked={!props.store.formAirplane() && props.store.formWifi()}
                  onCheckedChange={(v) => props.store.formWifi.set(v)}
                />
              </View>
              <HairlineDivider />
              <View
                style={{
                  flexDirection: "row",
                  alignItems: "center",
                  justifyContent: "space-between",
                  paddingHorizontal: 14,
                  paddingVertical: 11,
                }}
              >
                <Text style={{ fontSize: 14, fontWeight: "600", color: pal().ink }}>Tactile Haptics</Text>
                <Switch
                  checked={props.store.formHaptics()}
                  onCheckedChange={(v) => props.store.formHaptics.set(v)}
                />
              </View>
            </InsetCard>
          </View>

          {/* Group 2: Appearance & ProMotion */}
          <View style={{ gap: 6 }}>
            <Text style={{ fontSize: 11, fontWeight: "700", color: pal().inkMuted, paddingHorizontal: 6 }}>
              DISPLAY & MOTION
            </Text>
            <InsetCard style={{ padding: 14, gap: 12 }}>
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                <Text style={{ fontSize: 14, fontWeight: "600", color: pal().ink }}>Appearance</Text>
                <View style={{ flexDirection: "row", gap: 6 }}>
                  <ActionPill
                    testID="form-theme-light"
                    label="Light"
                    palette={pal()}
                    filled={props.store.theme() === "light"}
                    onPress={() => props.store.theme.set("light")}
                  />
                  <ActionPill
                    testID="form-theme-dark"
                    label="Dark"
                    accent={pal().purple}
                    palette={pal()}
                    filled={props.store.theme() === "dark"}
                    onPress={() => props.store.theme.set("dark")}
                  />
                </View>
              </View>
              <HairlineDivider inset={0} />
              <View style={{ gap: 6 }}>
                <View style={{ flexDirection: "row", justifyContent: "space-between" }}>
                  <Text style={{ fontSize: 13, fontWeight: "600", color: pal().ink }}>Display Brightness</Text>
                  <Text style={{ fontSize: 12, color: pal().inkMuted }}>
                    {`${Math.round(props.store.formBrightness() * 100)}%`}
                  </Text>
                </View>
                <Slider
                  value={props.store.formBrightness()}
                  min={0.2}
                  max={1}
                  step={0.02}
                  onValueChange={(v) => props.store.formBrightness.set(v)}
                />
              </View>
              <HairlineDivider inset={0} />
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                <View>
                  <Text style={{ fontSize: 13, fontWeight: "600", color: pal().ink }}>Target Refresh Rate</Text>
                  <Text style={{ fontSize: 11, color: pal().inkMuted }}>{`${props.store.formRefreshHz()} Hz`}</Text>
                </View>
                <Stepper
                  value={props.store.formRefreshHz()}
                  min={60}
                  max={120}
                  step={30}
                  onValueChange={(v) => props.store.formRefreshHz.set(v)}
                />
              </View>
            </InsetCard>
          </View>

          {/* Group 3: Expandable Developer Diagnostics (dynamic subtree mount/unmount) */}
          <View style={{ gap: 6 }}>
            <Text style={{ fontSize: 11, fontWeight: "700", color: pal().inkMuted, paddingHorizontal: 6 }}>
              DEVELOPER DIAGNOSTICS
            </Text>
            <InsetCard style={{ padding: 14, gap: 10 }}>
              <View
                ref={(n) => registerTarget("form-disclosure-diag", n)}
                testID="form-disclosure-diag"
                focusable
                role="button"
                accessibilityLabel="Toggle Diagnostics"
                onClick={() => props.store.formDiagExpanded.update((e) => !e)}
                style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}
              >
                <Text style={{ fontSize: 14, fontWeight: "700", color: pal().ink }}>
                  Telemetry Endpoint & Validation
                </Text>
                <StatusTag
                  label={props.store.formDiagExpanded() ? "Expanded ▴" : "Expand ▾"}
                  color={pal().accent}
                />
              </View>
              <If when={props.store.formDiagExpanded()}>
                <View style={{ gap: 8 }}>
                  <Input
                    value={props.store.formEndpoint()}
                    placeholder="https://telemetry.impasto.dev/v2"
                    onValueChange={(t) => props.store.formEndpoint.set(t)}
                  />
                  <Text style={{ fontSize: 11, color: endpointValid() ? pal().green : pal().red }}>
                    {endpointValid() ? "✓ Valid HTTPS telemetry endpoint" : "✗ Endpoint must start with https://"}
                  </Text>
                </View>
              </If>
            </InsetCard>
          </View>
        </View>
      </Scroll>
    </View>
  );
}

export function FormMiniPreview(props: { active: boolean }): Child {
  return (
    <View style={{ flex: 1, padding: 6, gap: 5 }}>
      <View
        style={{
          height: 16,
          borderRadius: 5,
          backgroundColor: "#f1f5f9",
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          paddingHorizontal: 4,
        }}
      >
        <View style={{ width: 24, height: 5, borderRadius: 2, backgroundColor: "#94a3b8" }} />
        <View
          style={{
            width: 16,
            height: 9,
            borderRadius: 5,
            backgroundColor: props.active ? "#22c55e" : "#cbd5e1",
          }}
        />
      </View>
      <View style={{ height: 14, borderRadius: 5, backgroundColor: "#f1f5f9" }} />
      <View style={{ height: 14, borderRadius: 5, backgroundColor: "#f1f5f9" }} />
    </View>
  );
}
