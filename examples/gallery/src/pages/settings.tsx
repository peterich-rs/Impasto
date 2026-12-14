import { signal, Scroll, View } from "impasto";
import { Column, Dialog, Row, useToast } from "../ui/index.tsx";
import { store as devtools } from "@impasto/devtools";
import { loc } from "../copy.ts";
import { settings, updateSettings, type Updown } from "../state/settings.ts";
import { accountRef } from "../state/account-ref.ts";
import { Action, colors, filling, Glyph, Label, Rule, Section, Segments, tone } from "../widgets/stocks/ui.tsx";

const updowns: readonly Updown[] = ["cn", "intl"];
const locales: readonly ("zh" | "en")[] = ["zh", "en"];
const speeds: readonly number[] = [1, 60, 240];

export function SettingsPage(props: { router: { push(path: string): unknown } }) {
  const account = accountRef();
  const toast = useToast();
  const confirmReset = signal(false);
  const updownLabel = (value: Updown) => (value === "cn" ? loc("红涨绿跌", "Red up") : loc("绿涨红跌", "Green up"));
  const speedLabel = (scale: number) => (scale === 1 ? loc("实时", "Realtime") : `${scale}×`);

  return (
    <Column style={[filling, { backgroundColor: colors.bg }]}>
      <Scroll style={filling}>
        <Column style={{ width: "100%", flexShrink: 0 }}>
          <Section
            title={loc("设置", "Settings")}
            style={{ paddingTop: 10, paddingBottom: 10 }}
            action={
              <If when={devtools.available()}>
                <Glyph
                  name="more"
                  title={loc("调试", "Devtools")}
                  onClick={() => devtools.open()}
                  size={18}
                  color={colors.dim}
                  compact
                  style={{ backgroundColor: "transparent" }}
                />
              </If>
            }
          />
          <Rule />
          <Section title={loc("涨跌配色", "Up/down colors")} note={loc("示例 上涨 · 下跌", "sample up · down")}>
            <Segments
              options={updowns}
              selected={settings.updown}
              label={updownLabel}
              onSelect={(value) => updateSettings({ updown: value })}
            />
            <Row style={{ gap: 8, alignItems: "baseline" }}>
              <Label size={13} weight={600} color={tone(1.5)} style={{ fontFamily: "Monospace" }}>+1.50%</Label>
              <Label size={13} weight={600} color={tone(-1.5)} style={{ fontFamily: "Monospace" }}>-1.50%</Label>
            </Row>
          </Section>
          <Rule />
          <Section title={loc("外观", "Appearance")}>
            <Segments
              options={["dark", "light"] as const}
              selected={settings.brightness}
              label={(value) => (value === "dark" ? loc("深色", "Dark") : loc("浅色", "Light"))}
              onSelect={(brightness) => updateSettings({ brightness })}
            />
          </Section>
          <Rule />
          <Section title={loc("语言", "Language")}>
            <Segments
              options={locales}
              selected={settings.locale}
              label={(value) => (value === "zh" ? "中文" : "English")}
              onSelect={(value) => updateSettings({ locale: value })}
            />
          </Section>
          <Rule />
          <Section title={loc("行情速度", "Market speed")} note={loc("模拟时钟倍率", "simulation clock")}>
            <Segments
              options={speeds}
              selected={settings.timeScale}
              label={speedLabel}
              onSelect={(value) => updateSettings({ timeScale: value })}
            />
          </Section>
          <Rule />
          <Section title={loc("排版与交互", "Typography")}>
            <Action label={loc("富文本选区", "Rich text selection")} onClick={() => props.router.push("/text-selection")} />
          </Section>
          <Rule />
          <Section title={loc("模拟账户", "Paper account")}>
            <Column style={{ gap: 8 }}>
              <Action label={loc("重置模拟账户", "Reset paper account")} onClick={() => confirmReset.set(true)} />
              <Label size={11} color={colors.faint} style={{ numberOfLines: 2 }}>
                {loc("只清空资金、持仓和委托，自选与设置保留", "Clears cash, positions, and orders only")}
              </Label>
            </Column>
          </Section>
          <Rule />
          <Section>
            <Label size={12} color={colors.faint} style={{ textAlign: "center" }}>
              {loc("Impasto Quotes · Skia + Solid2 · 模拟盘", "Impasto Quotes · Skia + Solid2 · paper trading")}
            </Label>
          </Section>
          <View style={{ height: 90, flexShrink: 0 }} />
        </Column>
      </Scroll>
      <Dialog open={confirmReset()} onClose={() => confirmReset.set(false)} title={loc("重置账户", "Reset account")}>
        <Column style={{ gap: 12 }}>
          <Label size={14} style={{ numberOfLines: 3 }}>
            {loc("确认清空模拟账户？自选和设置不会改动。", "Reset the paper account? Watchlist and settings stay.")}
          </Label>
          <Row style={{ gap: 8 }}>
            <Action label={loc("取消", "Cancel")} onClick={() => confirmReset.set(false)} style={{ flex: 1 }} />
            <Action
              label={loc("确认重置", "Reset")}
              primary
              onClick={() => {
                account.reset();
                confirmReset.set(false);
                toast.show({ text: loc("账户已重置", "Account reset") });
              }}
              style={{ flex: 1 }}
            />
          </Row>
        </Column>
      </Dialog>
    </Column>
  );
}
