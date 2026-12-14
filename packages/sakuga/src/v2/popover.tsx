import {
  type Child,
  type Node,
  Overlay,
  Text,
  View,
  effect,
  signal,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  SakugaBackLayer,
  at,
  kira,
  later,
  puff,
  sakugaTokens,
  scrollRollShut,
  scrollUnfurl,
  sfx,
  triggerHaptic,
  skClip,
  useSakugaBackLayer,
  useSquashy,
} from "../core/index.ts";

export interface SakugaPopoverAction {
  id: string;
  label: string;
}

export interface SakugaPopoverProps {
  label?: string;
  actions?: readonly SakugaPopoverAction[];
  onAction?: (action: SakugaPopoverAction) => void;
  onToggle?: (open: boolean) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_ACTIONS: readonly SakugaPopoverAction[] = [
  { id: "dup", label: "Duplicate cut" },
  { id: "export", label: "Export frames" },
  { id: "delete", label: "Delete layer" },
];

export function SakugaPopover(props: SakugaPopoverProps): Child {
  const open = signal(false);
  const mounted = signal(false);
  const progress = signal(0);
  const trigNode = signal<Node | null>(null);
  const popNode = signal<Node | null>(null);
  const back = useSakugaBackLayer();

  const trigSq = useSquashy({ k: 520, d: 16, wide: 0.22 });
  let seq = 0;

  effect(() => {
    const node = trigNode();
    if (!node) return;
    return trigSq.bind(node);
  });

  const openScroll = () => {
    const n = ++seq;
    open.set(true);
    mounted.set(true);
    progress.set(0);
    trigSq.squash.to(1, { from: 0.84 });
    props.onToggle?.(true);

    const t = at(trigNode());
    puff(t.x - 56, t.y + 38, { size: 13, n: 4, vx: -62, vy: 8, life: 0.18 });
    puff(t.x + 56, t.y + 38, { size: 13, n: 4, vx: 62, vy: 8, life: 0.18 });
    sfx("pon", t.x + 98, t.y - 16, { size: 74, rot: -0.1, life: 0.11 });
    triggerHaptic("light");

    later(24, () => {
      if (n !== seq) return;
      const pr = at(popNode());
      const pw = pr.w > 0 ? pr.w : 168;
      const ph = pr.h > 0 ? pr.h : 128;
      const px = pr.w > 0 ? pr.x : t.x;
      const topY = pr.w > 0 ? pr.y - pr.h / 2 : t.y + t.h / 2 + 10;

      scrollUnfurl(px, topY, pw, ph, {
        life: 0.34,
        startP: 0,
        isAlive: () => n === seq,
        onStep: (p) => progress.set(p),
        onDone: () => {
          progress.set(1);
          const tr = at(popNode(), 1, 0);
          const bl = at(popNode(), 0, 1);
          if (tr.w > 0) {
            kira(tr.x + 8, tr.y - 10, { r: 14, life: 0.3 });
            kira(bl.x - 10, bl.y + 6, { r: 11, life: 0.28 });
          }
        },
      });
      later(125, () => {
        if (n !== seq) return;
        sfx("shururu", px, topY + ph + 36, { size: 96, rot: -0.06, life: 0.24 });
      });
    });
  };

  const closeScroll = () => {
    if (!open()) return;
    const n = ++seq;
    open.set(false);
    props.onToggle?.(false);
    const pr = at(popNode());
    const t = at(trigNode());
    const pw = pr.w > 0 ? pr.w : 168;
    const ph = pr.h > 0 ? pr.h : 128;
    const px = pr.w > 0 ? pr.x : t.x;
    const topY = pr.w > 0 ? pr.y - pr.h / 2 : t.y + t.h / 2 + 10;

    scrollRollShut(px, topY, pw, ph, {
      life: 0.4,
      startP: progress(),
      isAlive: () => n === seq,
      onStep: (p) => progress.set(p),
      onDone: () => {
        if (n !== seq) return;
        mounted.set(false);
        progress.set(0);
      },
    });
    later(150, () => {
      if (n !== seq) return;
      sfx("shu", px, topY + 102, { size: 96, rot: -0.07, life: 0.24 });
    });
    triggerHaptic("light");
  };

  const clipPathStr = () => {
    const p = progress();
    if (p >= 0.999) return "none" as const;
    const botPct = ((1 - p) * 100).toFixed(2);
    return `inset(0px -14px ${botPct}% -14px)` as const;
  };

  return (
    <SakugaBackLayer layer={back} style={props.style}>
      <View testID={props.testID}>
        <View
          ref={trigNode}
          role="button"
          focusable
          accessibilityLabel={props.label ?? "Actions"}
          onClick={() => (open() ? closeScroll() : openScroll())}
          style={{
            paddingTop: 10,
            paddingBottom: 10,
            paddingLeft: 18,
            paddingRight: 18,
            borderWidth: sakugaTokens().borderWidth,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            borderRadius: 13,
            backgroundColor: sakugaTokens().card,
            boxShadow: sakugaTokens().shadow,
            cursor: "pointer",
          }}
        >
          <Text
            value={props.label ?? "Actions ▾"}
            style={{ fontSize: 14.5, fontWeight: "800", color: sakugaTokens().ink }}
          />
        </View>

        <If when={mounted()}>
          <Overlay
            anchor={trigNode()}
            placement="bottom"
            onPressOutside={closeScroll}
            onCancel={closeScroll}
          >
            <View
              ref={popNode}
              role="menu"
              style={{
                width: 168,
                marginTop: 10,
                padding: 6,
                gap: 4,
                borderWidth: sakugaTokens().borderWidth,
                borderStyle: "solid",
                borderColor: sakugaTokens().ink,
                borderRadius: 14,
                backgroundColor: sakugaTokens().card,
                boxShadow: sakugaTokens().shadow,
                clipPath: skClip(clipPathStr()),
              }}
            >
              <Each of={props.actions ?? DEFAULT_ACTIONS} key={(a) => a.id}>
                {(action) => (
                  <View
                    role="menuitem"
                    accessibilityLabel={action().label}
                    focusable
                    onClick={() => {
                      props.onAction?.(action());
                      closeScroll();
                    }}
                    hoverStyle={{ backgroundColor: sakugaTokens().hoverBg }}
                    style={{
                      paddingTop: 9,
                      paddingBottom: 9,
                      paddingLeft: 10,
                      paddingRight: 10,
                      borderRadius: 9,
                      cursor: "pointer",
                    }}
                  >
                    <Text
                      value={action().label}
                      style={{
                        fontSize: 13.5,
                        fontWeight: "700",
                        color: sakugaTokens().ink,
                      }}
                    />
                  </View>
                )}
              </Each>
            </View>
          </Overlay>
        </If>
      </View>
    </SakugaBackLayer>
  );
}
