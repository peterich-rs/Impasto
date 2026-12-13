import { cleanup, computed, Input, List, signal, View } from "impasto";
import { Column, Row, Pressable, Role } from "../ui/index.tsx";
import { type Router } from "../ui/router.tsx";
import { loc } from "../copy.ts";
import type { Instrument } from "../engine/types.ts";
import { useBinder } from "../state/quotes-provider.tsx";
import { Action, change, code, colors, filling, Glyph, Label, PriceTag, Rule, Section } from "../widgets/stocks/ui.tsx";
import { fmtPrice } from "../format.ts";
import { inWatchlist, toggleWatch } from "../state/watchlist.ts";

const HOT = ["00700.HK", "AAPL.US", "600519.CN", "NVDA.US", "TSLA.US", "09988.HK"];
const DEBOUNCE_MS = 200;

export function SearchPage(props: { router: Router }) {
  const { engine } = useBinder();
  const term = signal("");
  const query = signal("");
  let debounce: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => clearTimeout(debounce));

  const results = computed<readonly Instrument[]>(() => {
    const text = query().trim().toLowerCase();
    if (text.length === 0) return [];
    return engine
      .instruments()
      .filter((instrument) =>
        instrument.symbol.toLowerCase().includes(text) ||
        instrument.name.toLowerCase().includes(text),
      );
  });

  const open = (symbol: string) => {
    clearTimeout(debounce);
    term.set(symbol);
    void props.router.push(`/stock/${symbol}`);
  };

  return (
    <View class="flex-col" style={[filling, { backgroundColor: colors.bg }]}>
      <Row style={{ minHeight: 52, paddingLeft: 8, paddingRight: 12, alignItems: "center", gap: 8 }}>
        <Glyph name="back" title={loc("返回", "Back")} onClick={() => void props.router.pop()} />
        <Label size={18} weight={600} style={{ flex: 1 }}>{loc("搜索", "Search")}</Label>
      </Row>
      <Rule />
      <View class="flex-col p-4 gap-3 min-h-0 flex-1">
        <Input
          class="h-10 px-3 border"
          style={{
            backgroundColor: colors.raised,
            borderColor: colors.line,
            color: colors.ink,
            borderRadius: 10,
            borderCurve: "continuous",
          }}
          focusStyle={{ borderColor: colors.lime }}
          value={term()}
          placeholder={loc("代码或名称", "Symbol or name")}
          returnKeyType="search"
          accessibilityLabel={loc("搜索", "Search")}
          onChange={(value) => {
            term.set(value);
            clearTimeout(debounce);
            debounce = setTimeout(() => query.set(value), DEBOUNCE_MS);
          }}
          onSubmit={() => {
            clearTimeout(debounce);
            query.set(term());
          }}
        />
        <If
          when={query().trim().length === 0}
          else={
            <List
              items={results()}
              key={(instrument) => instrument.symbol}
              estimatedItemHeight={62}
              overscan={6}
              separator={{ color: colors.line, thickness: 1 }}
              style={filling}
              empty={
                <Label color={colors.dim} style={{ padding: 16, textAlign: "center" }}>
                  {loc("没有匹配的标的", "No matching symbols")}
                </Label>
              }
              renderItem={(instrument) => (
                <HitRow instrument={instrument()} engine={engine} onOpen={open} />
              )}
            />
          }
        >
          <Section title={loc("热门", "Hot")} style={{ padding: 0 }}>
            <Row style={{ gap: 8, flexWrap: "wrap" }}>
              <Each of={HOT}>
                {(symbol) => <Action label={code(symbol())} onClick={() => open(symbol())} />}
              </Each>
            </Row>
          </Section>
        </If>
      </View>
    </View>
  );
}

function HitRow(props: {
  instrument: Instrument;
  engine: ReturnType<typeof useBinder>["engine"];
  onOpen: (symbol: string) => void;
}) {
  const saved = () => inWatchlist(props.instrument.symbol);
  return (
    <Pressable
      role={Role.Button}
      hoverStyle={{ backgroundColor: `${colors.raised}66` }}
      onClick={() => props.onOpen(props.instrument.symbol)}
      style={{
        paddingLeft: 4,
        paddingRight: 4,
        paddingTop: 10,
        paddingBottom: 10,
        flexDirection: "row",
        gap: 10,
        alignItems: "center",
      }}
    >
      <Column style={{ flex: 1, minWidth: 0, gap: 3 }}>
        <Row style={{ gap: 6, alignItems: "baseline" }}>
          <Label size={15} weight={600}>{code(props.instrument.symbol)}</Label>
          <Label size={12} color={colors.dim}>{props.instrument.name}</Label>
        </Row>
        <Label size={11} color={colors.faint}>{props.instrument.symbol}</Label>
      </Column>
      <Glyph
        name={saved() ? "starFilled" : "star"}
        title={saved() ? loc("移出自选", "Remove from watchlist") : loc("加入自选", "Add to watchlist")}
        onClick={() => toggleWatch(props.instrument.symbol)}
        size={18}
        color={saved() ? colors.amber : colors.faint}
        style={{ backgroundColor: "transparent" }}
      />
      <Price value={props.instrument.symbol} engine={props.engine} />
    </Pressable>
  );
}

function Price(props: { value: string; engine: ReturnType<typeof useBinder>["engine"] }) {
  return (
    <PriceTag
      value={fmtPrice(props.engine.quote(props.value).last)}
      change={change(props.engine.quote(props.value))}
    />
  );
}
