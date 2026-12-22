import {
  Canvas,
  Scroll,
  Text,
  View,
  cleanup,
  computed,
  createScrollController,
  effect,
  onLayout,
  prefetchImage,
  signal,
  windowMetrics,
  type CanvasRenderingContext2D,
  type Child,
  type Node,
  type TextStyle,
  type ViewStyle,
} from "impasto";
import {
  SAKUGA_WORD_NAMES,
  TOGGLE_SPRITE_SHEET_URI,
  SakugaAccordion,
  SakugaAgentStatus,
  SakugaButton,
  SakugaCheckbox,
  SakugaCommand,
  SakugaComposer,
  SakugaCopy,
  SakugaDial,
  SakugaDialog,
  SakugaDropzone,
  SakugaHoldButton,
  SakugaInput,
  SakugaNotifyStack,
  SakugaOtp,
  SakugaPopover,
  SakugaProgress,
  SakugaProvider,
  SakugaPullRefresh,
  SakugaRadio,
  SakugaRating,
  SakugaSegmented,
  SakugaSelect,
  SakugaSlider,
  SakugaSortable,
  SakugaStarRating,
  SakugaStepper,
  SakugaSwipeDeck,
  SakugaTabs,
  SakugaToast,
  SakugaToggle,
  SakugaTooltip,
  at,
  dotted,
  hollow,
  later,
  paintWord,
  sakugaTokens,
  sfx,
  type SakugaButtonHandle,
  type SakugaToastHandle,
  type SakugaWordName,
} from "@impasto/sakuga";
import { SakugaTunePanel } from "./tune-panel.tsx";

type GalleryFilter = "all" | "v2" | "v1" | "sfx";

interface CardProps {
  name: string;
  tag: string;
  how: string;
  isNew?: boolean;
  wide?: boolean;
  tall?: boolean;
  said?: () => string;
  children: Child;
}

function DemoCard(props: CardProps): Child {
  return (
    <View
      style={{
        width: props.wide ? 756 : 368,
        minHeight: props.tall ? 330 : 272,
        flexDirection: "column",
        borderWidth: 1.5,
        borderColor: sakugaTokens().soft,
        borderRadius: 18,
        backgroundColor: sakugaTokens().card,
        paddingTop: 14,
        paddingBottom: 14,
        paddingLeft: 16,
        paddingRight: 16,
        gap: 8,
      }}
    >
      <View style={{ flexDirection: "row", alignItems: "center", flexWrap: "wrap", gap: 6 }}>
        <Text
          style={{
            fontSize: 15,
            fontWeight: 700,
            color: sakugaTokens().ink,
          }}
          value={props.name}
        />
        <If when={Boolean(props.isNew)}>
          {() => (
            <View
              style={{
                paddingTop: 2,
                paddingBottom: 2,
                paddingLeft: 7,
                paddingRight: 7,
                borderRadius: 999,
                backgroundColor: sakugaTokens().hoverBg,
                borderWidth: 1,
                borderColor: sakugaTokens().acc,
              }}
            >
              <Text
                style={{
                  fontSize: 10,
                  fontWeight: 800,
                  color: sakugaTokens().acc,
                }}
                value="NEW"
              />
            </View>
          )}
        </If>
        <Text
          style={{
            fontSize: 12.5,
            fontWeight: 600,
            color: sakugaTokens().dim,
          }}
          value={`<${props.tag}>`}
        />
      </View>

      <Text
        style={{
          fontSize: 12.5,
          color: sakugaTokens().dim,
        }}
        value={props.how}
      />

      <View
        style={{
          flexGrow: 1,
          minHeight: props.tall ? 210 : 158,
          alignItems: "center",
          justifyContent: "center",
          paddingTop: 14,
          paddingBottom: 14,
        }}
      >
        {props.children}
      </View>

      <Text
        style={{
          minHeight: 18,
          fontSize: 12.5,
          fontWeight: 600,
          color: sakugaTokens().dim,
          textAlign: "center",
        }}
        value={props.said ? props.said() : ""}
      />
    </View>
  );
}

function SfxChip(props: {
  word: SakugaWordName;
  index: number;
  warm: () => boolean;
  onFire: (word: string) => void;
}): Child {
  let chipNode: Node | null = null;
  let fireCount = 0;

  const bakedPreview = computed(() => {
    const tk = sakugaTokens();
    const isAlt = props.index % 3 === 1;
    const isHollow = props.index % 3 === 2;
    return paintWord(props.word, {
      col: isHollow ? tk.card : isAlt ? tk.acc : tk.ink,
      edge: isHollow || isAlt ? tk.ink : tk.card,
      dots: isAlt,
    });
  });

  const drawPreview = (ctx: CanvasRenderingContext2D, size: { width: number; height: number }) => {
    const baked = bakedPreview();
    if (!baked) return;
    const w = size.width;
    const h = size.height;
    const fit = Math.min((w - 8) / baked.width, (h - 6) / baked.height);
    const dw = baked.width * fit;
    const dh = baked.height * fit;
    ctx.drawImage(baked, (w - dw) * 0.5, (h - dh) * 0.5, dw, dh);
  };

  const handleFire = () => {
    const p = at(chipNode, 0.5, 0.15);
    fireCount += 1;
    const mode = fireCount % 3;
    const opts =
      mode === 1 ? dotted() : mode === 2 ? hollow() : { col: sakugaTokens().acc };
    sfx(props.word, p.x, p.y - 10, {
      size: 62,
      rot: (fireCount % 2 === 0 ? 1 : -1) * 0.12,
      life: 0.72,
      ...opts,
    });
    props.onFire(props.word);
  };

  return (
    <View
      ref={(node) => {
        chipNode = node;
      }}
      role="button"
      accessibilityLabel={`SFX ${props.word}`}
      onClick={handleFire}
      style={{
        width: 112,
        paddingTop: 8,
        paddingBottom: 8,
        paddingLeft: 6,
        paddingRight: 6,
        borderRadius: 12,
        borderWidth: 1.5,
        borderColor: sakugaTokens().soft,
        backgroundColor: sakugaTokens().card,
        flexDirection: "column",
        alignItems: "center",
        gap: 4,
        cursor: "pointer",
      }}
    >
      <If when={props.warm()} else={<View style={{ width: 96, height: 40 }} />}>
        <Canvas
          deferWhenOffscreen={false}
          pointerEvents="none"
          style={{ width: 96, height: 40 }}
          draw={drawPreview}
        />
      </If>
      <Text
        style={{
          fontSize: 11,
          fontWeight: 700,
          color: sakugaTokens().dim,
        }}
        value={props.word}
      />
    </View>
  );
}

function filterPillStyle(active: boolean): ViewStyle {
  const tk = sakugaTokens();
  return {
    paddingTop: 6,
    paddingBottom: 6,
    paddingLeft: 13,
    paddingRight: 13,
    borderRadius: 999,
    borderWidth: 1.5,
    borderColor: active ? tk.ink : tk.soft,
    backgroundColor: active ? tk.ink : tk.card,
    cursor: "pointer",
  };
}

function filterTextStyle(active: boolean): TextStyle {
  const tk = sakugaTokens();
  return {
    fontSize: 13,
    fontWeight: 700,
    color: active ? tk.card : tk.ink,
  };
}

export function SakugaGalleryApp(): Child {
  const scroll = createScrollController();
  // Decode the 43-frame sheet before the first scroll reaches the toggle.
  const sheetReady = signal(false);
  void prefetchImage(TOGGLE_SPRITE_SHEET_URI).then(
    () => sheetReady.set(true),
    // Leave the canvas deferred so it can retry when first shown.
    () => sheetReady.set(false),
  );
  const filter = signal<GalleryFilter>("all");
  const sfxSectionNode = signal<Node | null>(null);
  const sfxNearViewport = signal(false);
  const sfxThreshold = signal<number | null>(null);
  const sfxWarmCount = signal(0);

  // Measure the SFX section offset once layout settles with a real viewport, then arm a compositor
  // threshold 1000pt ahead of the viewport so the 38 offscreen previews do not bake on frame 1.
  effect(() => {
    if (sfxNearViewport() || filter() === "sfx") return;
    const winH = windowMetrics().height;
    const node = sfxSectionNode();
    if (winH <= 0 || !node) return;
    let stopLayout: (() => void) | null = null;
    const measure = () => {
      const viewport = scroll.node()?.sceneRect();
      const box = node.sceneRect();
      if (
        !viewport ||
        !box ||
        viewport.height <= 0 ||
        viewport.height > winH + 1 ||
        box.width <= 0 ||
        box.height <= 0
      ) {
        return;
      }
      const top = Math.round(box.y - viewport.y + scroll.offset().y);
      const triggerAt = Math.max(0, top - viewport.height - 1000);
      if (scroll.offset().y >= triggerAt) {
        sfxNearViewport.set(true);
      } else {
        sfxThreshold.set(triggerAt);
      }
      if (stopLayout) {
        stopLayout();
        stopLayout = null;
      }
    };
    stopLayout = onLayout(measure);
    cleanup(() => {
      stopLayout?.();
      stopLayout = null;
    });
    measure();
  });

  effect(() => {
    if (sfxNearViewport() || filter() === "sfx") return;
    const triggerAt = sfxThreshold();
    if (triggerAt === null) return;
    cleanup(
      scroll.onThreshold({ value: triggerAt, hysteresis: 64 }, (passed) => {
        if (passed) sfxNearViewport.set(true);
      }),
    );
  });

  const sfxMounted = () => filter() === "sfx" || sfxNearViewport();

  // Warm the 38 Potrace previews in small batches so scrolling into the SFX wall never spikes a single frame.
  effect(() => {
    if (!sfxMounted()) return;
    const total = SAKUGA_WORD_NAMES.length;
    if (sfxWarmCount() >= total) return;
    const BATCH = 8;
    if (sfxWarmCount() === 0) {
      sfxWarmCount.set(Math.min(total, BATCH));
    }
    let timer: ReturnType<typeof setTimeout> | null = null;
    const step = () => {
      timer = null;
      const next = Math.min(total, sfxWarmCount() + BATCH);
      sfxWarmCount.set(next);
      if (next < total) {
        timer = setTimeout(step, 24);
      }
    };
    if (sfxWarmCount() < total) {
      timer = setTimeout(step, 24);
    }
    cleanup(() => {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
    });
  });

  // Status readouts per card
  const saidDropzone = signal("");
  const saidCommand = signal("");
  const saidAgent = signal("Phase: idle");
  const saidSelect = signal("");
  const saidPull = signal("");
  const saidSwipe = signal("");
  const saidStepper = signal("Value: 4");
  const saidCopy = signal("");
  const saidAccordion = signal("Closed");
  const saidSegmented = signal("Selected: All");
  const saidComposer = signal("");
  const saidOtp = signal("");
  const saidDialog = signal("");
  const saidHold = signal("");
  const saidStarV2 = signal("");
  const saidNotify = signal("");
  const saidPopover = signal("");
  const saidSortable = signal("");
  const saidDial = signal("Overdrive: 0.40x");

  const saidPrimary = signal("");
  const saidSecondary = signal("");
  const saidToggle = signal("Off");
  const saidSlider = signal("Volume: 30%");
  const saidCheckbox = signal("Unchecked");
  const saidRadio = signal("Selected: Option A");
  const saidInput = signal("");
  const saidTabs = signal("Tab: Home");
  const saidProgress = signal("Streaming demo");
  const saidRating = signal("");
  const saidToast = signal("");
  const saidTooltip = signal("");
  const saidSfx = signal("Tap any katakana word to fire it live on the VFX canvas.");

  let primaryBtn: SakugaButtonHandle | null = null;
  let toastRef: SakugaToastHandle | null = null;

  const showV2 = () => filter() === "all" || filter() === "v2";
  const showV1 = () => filter() === "all" || filter() === "v1";
  const showSfx = () => filter() === "all" || filter() === "sfx";

  return (
    <SakugaProvider>
      <View
        style={{
          flexGrow: 1,
          width: "100%",
          height: "100%",
          // Keep the scrolling viewport outside the native window drag region.
          paddingTop: windowMetrics().titlebarArea.height,
          backgroundColor: sakugaTokens().paper,
        }}
      >
        <Scroll
          scrollController={scroll}
          style={{
            flexGrow: 1,
            width: "100%",
            height: "100%",
          }}
        >
          <View
            style={{
              width: "100%",
              maxWidth: 1180,
              alignSelf: "center",
              paddingTop: Math.max(0, 28 - windowMetrics().titlebarArea.height),
              paddingBottom: 96,
              paddingLeft: 24,
              paddingRight: 24,
              gap: 20,
            }}
          >
            {/* Header */}
            <View style={{ gap: 8 }}>
              <Text
                style={{
                  fontSize: 32,
                  fontWeight: 800,
                  color: sakugaTokens().ink,
                }}
                value="Sakuga VFX"
              />
              <Text
                style={{
                  fontSize: 14.5,
                  color: sakugaTokens().dim,
                  maxWidth: 740,
                }}
                value="30 anime-reactive controls built natively on Impasto + Skia: squash-and-overshoot springs, 42 procedural sakuga FX primitives (Yutapon 3D debris cubes, Kutsuna lightning, Itano contrails, ground-slam craters, liquid crowns, katana slashes), 43-frame WebP sprite toggle, and 38 Potrace-traced katakana SFX."
              />

              {/* Section Filter Tabs */}
              <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8, paddingTop: 6 }}>
                <View
                  role="button"
                  accessibilityLabel="All (30)"
                  onClick={() => filter.set("all")}
                  style={filterPillStyle(filter() === "all")}
                >
                  <Text style={filterTextStyle(filter() === "all")} value="All (30)" />
                </View>
                <View
                  role="button"
                  accessibilityLabel="New in v2 (19)"
                  onClick={() => filter.set("v2")}
                  style={filterPillStyle(filter() === "v2")}
                >
                  <Text style={filterTextStyle(filter() === "v2")} value="New in v2 (19)" />
                </View>
                <View
                  role="button"
                  accessibilityLabel="Classic (11)"
                  onClick={() => filter.set("v1")}
                  style={filterPillStyle(filter() === "v1")}
                >
                  <Text style={filterTextStyle(filter() === "v1")} value="Classic (11)" />
                </View>
                <View
                  role="button"
                  accessibilityLabel="Katakana SFX (38)"
                  onClick={() => filter.set("sfx")}
                  style={filterPillStyle(filter() === "sfx")}
                >
                  <Text
                    style={filterTextStyle(filter() === "sfx")}
                    value="Katakana SFX (38)"
                  />
                </View>
              </View>
            </View>

            {/* Live Feel Tuning Bar */}
            <SakugaTunePanel />

            {/* SECTION 1: NEW IN V2 (19 CONTROLS) */}
            <If when={showV2()}>
              {() => (
                <View style={{ gap: 14, paddingTop: 6 }}>
                  <View style={{ flexDirection: "row", alignItems: "baseline", gap: 10 }}>
                    <Text
                      style={{
                        fontSize: 20,
                        fontWeight: 800,
                        color: sakugaTokens().ink,
                      }}
                      value="New in v2"
                    />
                    <Text
                      style={{
                        fontSize: 13,
                        color: sakugaTokens().dim,
                      }}
                      value="19 anime-reactive controls with 3D debris, lightning, wind ribbons & katakana SFX"
                    />
                  </View>

                  <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 18 }}>
                    <DemoCard
                      name="Crater Dropzone"
                      tag="SakugaDropzone"
                      how="Drag the sample chip onto the box (or tap Drop sample) for a crater impact."
                      isNew
                      tall
                      said={saidDropzone}
                    >
                      <SakugaDropzone
                        onDrop={(name) => saidDropzone.set(`Dropped: ${name}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Command Palette"
                      tag="SakugaCommand"
                      how="Click Open ⌘K, filter commands, and execute with an electric bolt."
                      isNew
                      tall
                      said={saidCommand}
                    >
                      <SakugaCommand
                        onExecute={(item) => saidCommand.set(`Executed: ${item.label}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="AI Agent Status"
                      tag="SakugaAgentStatus"
                      how="Tap any phase pill or hit Run turn ▶ to watch all 5 anime states."
                      isNew
                      said={saidAgent}
                    >
                      <SakugaAgentStatus
                        scrollController={scroll}
                        onStateChange={(phase) => saidAgent.set(`Phase: ${phase}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Katana Select"
                      tag="SakugaSelect"
                      how="Click to slice the seam open with a katana flash, then pick an option."
                      isNew
                      tall
                      said={saidSelect}
                    >
                      <SakugaSelect
                        placeholder="Choose model"
                        options={[
                          { value: "flash", label: "Flash" },
                          { value: "pro", label: "Pro" },
                          { value: "ultra", label: "Ultra" },
                        ]}
                        onChange={(value) => saidSelect.set(`Model: ${value}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Liquid Pull-to-Refresh"
                      tag="SakugaPullRefresh"
                      how="Drag the Feed card downward and release for a liquid crown snap."
                      isNew
                      tall
                      said={saidPull}
                    >
                      <SakugaPullRefresh
                        onRefresh={(count) => saidPull.set(`Refreshed #${count}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Wind-Smear Swipe Deck"
                      tag="SakugaSwipeDeck"
                      how="Drag or flick cards left/right (or use buttons) for smear trails."
                      isNew
                      tall
                      said={saidSwipe}
                    >
                      <SakugaSwipeDeck
                        onSwipe={(card, dir) =>
                          saidSwipe.set(`Swiped ${dir}: ${card.title}`)
                        }
                      />
                    </DemoCard>

                    <DemoCard
                      name="Kinetic Stepper"
                      tag="SakugaStepper"
                      how="Tap − or + to roll digits with native strokeText afterimage trails."
                      isNew
                      said={saidStepper}
                    >
                      <SakugaStepper
                        defaultValue={4}
                        onChange={(value) => saidStepper.set(`Value: ${value}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Impact Copy Pill"
                      tag="SakugaCopy"
                      how="Click to snap a 2-frame impact flash and copy to clipboard."
                      isNew
                      said={saidCopy}
                    >
                      <SakugaCopy
                        value="impasto add @impasto/sakuga"
                        onCopy={(value) => saidCopy.set(`Copied: ${value}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Cape-Whip Accordion"
                      tag="SakugaAccordion"
                      how="Click to crack open with curling wind ribbons and cape vortexes."
                      isNew
                      tall
                      said={saidAccordion}
                    >
                      <SakugaAccordion
                        heading="Tool trace · 3 steps"
                        onToggle={(open) => saidAccordion.set(open ? "Unfurled" : "Closed")}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Flash-Step Segmented Bar"
                      tag="SakugaSegmented"
                      how="Click any tab to Shunpo flash-step with brake dust skids."
                      isNew
                      said={saidSegmented}
                    >
                      <SakugaSegmented
                        options={[
                          { value: "All", label: "All" },
                          { value: "FX", label: "FX" },
                          { value: "Genga", label: "Genga" },
                          { value: "UI", label: "UI" },
                        ]}
                        onChange={(value) => saidSegmented.set(`Selected: ${value}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Beam-Launch Composer"
                      tag="SakugaComposer"
                      how="Type for key pulses, then hit Launch ↑ to fire a beam jet."
                      isNew
                      tall
                      said={saidComposer}
                    >
                      <SakugaComposer
                        placeholder="Ask anything..."
                        onSend={(text) => saidComposer.set(`Launched: ${text}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Combo-Chain OTP"
                      tag="SakugaOtp"
                      how="Type 4 digits or hit Simulate combo for a 4-hit impact finisher."
                      isNew
                      said={saidOtp}
                    >
                      <SakugaOtp
                        onComplete={(code) => saidOtp.set(`Combo complete: ${code}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Ground-Slam Dialog"
                      tag="SakugaDialog"
                      how="Click Open Dialog for a sky-drop crater slam & blade zip dismiss."
                      isNew
                      tall
                      said={saidDialog}
                    >
                      <SakugaDialog
                        heading="Deploy release?"
                        onOpen={() => saidDialog.set("Dialog slammed open")}
                        onClose={() => saidDialog.set("Closed")}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Power-Charge Hold"
                      tag="SakugaHoldButton"
                      how="Press & hold (or tap Simulate) until the charge shatters."
                      isNew
                      said={saidHold}
                    >
                      <SakugaHoldButton
                        label="Hold to deploy"
                        doneLabel="Deployed"
                        onConfirm={() => saidHold.set("Confirmed at full charge!")}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Combo-Slash Star Rating"
                      tag="SakugaStarRating"
                      how="Hover to wind-charge, then click 5 for Z-slash + cross-nova."
                      isNew
                      said={saidStarV2}
                    >
                      <SakugaStarRating
                        onChange={(value) => saidStarV2.set(`Rated ${value} / 5`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Itano Notification Stack"
                      tag="SakugaNotifyStack"
                      how="Click + Incoming, dismiss a toast, or Clear all for Itano contrails."
                      isNew
                      tall
                      said={saidNotify}
                    >
                      <SakugaNotifyStack
                        onClear={() => saidNotify.set("Cleared all alerts")}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Ninja-Scroll Popover"
                      tag="SakugaPopover"
                      how="Click Actions ▾ to unfurl the scroll and roll shut into smoke."
                      isNew
                      tall
                      said={saidPopover}
                    >
                      <SakugaPopover
                        label="Actions"
                        onAction={(action) => saidPopover.set(`Action: ${action}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Mecha-Lock Sortable List"
                      tag="SakugaSortable"
                      how="Drag rows (or tap Demo swap) for hydraulic exhaust locks."
                      isNew
                      tall
                      said={saidSortable}
                    >
                      <SakugaSortable
                        onReorder={(items) =>
                          saidSortable.set(`Order: ${items.map((it) => it.label).join(" · ")}`)
                        }
                      />
                    </DemoCard>

                    <DemoCard
                      name="Overdrive Tachometer Dial"
                      tag="SakugaDial"
                      how="Drag toward 2.0 MAX or hit Overdrive ▶ for backfire exhaust."
                      isNew
                      tall
                      said={saidDial}
                    >
                      <SakugaDial
                        scrollController={scroll}
                        defaultValue={0.4}
                        onChange={(value) => saidDial.set(`Overdrive: ${value.toFixed(2)}x`)}
                      />
                    </DemoCard>
                  </View>
                </View>
              )}
            </If>

            {/* SECTION 2: CLASSIC COLLECTION (11 CONTROLS) */}
            <If when={showV1()}>
              {() => (
                <View style={{ gap: 14, paddingTop: 10 }}>
                  <View style={{ flexDirection: "row", alignItems: "baseline", gap: 10 }}>
                    <Text
                      style={{
                        fontSize: 20,
                        fontWeight: 800,
                        color: sakugaTokens().ink,
                      }}
                      value="Classic collection"
                    />
                    <Text
                      style={{
                        fontSize: 13,
                        color: sakugaTokens().dim,
                      }}
                      value="The original 11 controls (12 showcase cards) including the 43-frame WebP Toggle"
                    />
                  </View>

                  <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 18 }}>
                    <DemoCard
                      name="Primary button"
                      tag="SakugaButton"
                      how="Click it — lands a check confirmation burst after 760ms."
                      said={saidPrimary}
                    >
                      <SakugaButton
                        label="Confirm"
                        onReady={(handle) => {
                          primaryBtn = handle;
                        }}
                        onClick={() => {
                          saidPrimary.set("Clicked!");
                          later(760, () => {
                            primaryBtn?.done();
                            saidPrimary.set("Confirmed ✓");
                          });
                        }}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Secondary button"
                      tag="SakugaButton"
                      how="Click it for a quieter squash and puff reaction."
                      said={saidSecondary}
                    >
                      <SakugaButton
                        variant="secondary"
                        label="Cancel"
                        onClick={() => saidSecondary.set("Cancelled")}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Toggle"
                      tag="SakugaToggle"
                      how="43-frame hand-drawn WebP sprite sheet with liquid splash."
                      said={saidToggle}
                    >
                      <SakugaToggle
                        deferWhenOffscreen={!sheetReady()}
                        label="Notifications"
                        onChange={(checked) => saidToggle.set(checked ? "On" : "Off")}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Slider"
                      tag="SakugaSlider"
                      how="Drag fast and let go while moving to watch inertial wobble."
                      said={saidSlider}
                    >
                      <SakugaSlider
                        defaultValue={30}
                        label="Volume"
                        onInput={(v) => saidSlider.set(`Volume: ${Math.round(v)}%`)}
                        onChange={(v) => saidSlider.set(`Set volume: ${Math.round(v)}%`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Checkbox"
                      tag="SakugaCheckbox"
                      how="Tick it for an overshoot check stroke and starburst."
                      said={saidCheckbox}
                    >
                      <SakugaCheckbox
                        label="Remember me"
                        onChange={(checked) =>
                          saidCheckbox.set(checked ? "Checked ✓" : "Unchecked")
                        }
                      />
                    </DemoCard>

                    <DemoCard
                      name="Radio"
                      tag="SakugaRadio"
                      how="Pick the other option for a flying liquid dot jump."
                      said={saidRadio}
                    >
                      <SakugaRadio
                        label="Plan"
                        defaultValue="a"
                        options={[
                          { value: "a", label: "Option A" },
                          { value: "b", label: "Option B" },
                        ]}
                        onChange={(v) =>
                          saidRadio.set(`Selected: ${v === "a" ? "Option A" : "Option B"}`)
                        }
                      />
                    </DemoCard>

                    <DemoCard
                      name="Text input"
                      tag="SakugaInput"
                      how="Click and type for ink spark pops and squash bounces."
                      said={saidInput}
                    >
                      <SakugaInput
                        label="Text"
                        placeholder="Type something"
                        onChange={(v) => saidInput.set(v ? `Typed: ${v}` : "")}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Tabs"
                      tag="SakugaTabs"
                      how="Pick another tab for a spring arc jump and landing cloud."
                      said={saidTabs}
                    >
                      <SakugaTabs
                        label="Sections"
                        items={[
                          { value: "home", label: "Home" },
                          { value: "profile", label: "Profile" },
                          { value: "settings", label: "Settings" },
                        ]}
                        onChange={(_idx, item) => saidTabs.set(`Tab: ${item.label}`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Progress"
                      tag="SakugaProgress"
                      how="Plays a surged load with exhaust cloud and celebratory burst. Click to restart."
                      wide
                      said={saidProgress}
                    >
                      <SakugaProgress
                        scrollController={scroll}
                        demo
                        label="Loading"
                        onDone={() => saidProgress.set("100% Complete!")}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Rating"
                      tag="SakugaRating"
                      how="Give it five for sequential star pops and kira sparkles."
                      said={saidRating}
                    >
                      <SakugaRating
                        label="Rating"
                        onChange={(v) => saidRating.set(`Classic rating: ${v} / 5`)}
                      />
                    </DemoCard>

                    <DemoCard
                      name="Toast"
                      tag="SakugaToast"
                      how="Press Save to slam a toast card with dust clouds."
                      said={saidToast}
                    >
                      <View style={{ alignItems: "center", gap: 14 }}>
                        <SakugaButton
                          variant="secondary"
                          label="Save"
                          onClick={() => {
                            toastRef?.show("Saved!");
                            saidToast.set("Toast shown");
                          }}
                        />
                        <SakugaToast
                          onReady={(handle) => {
                            toastRef = handle;
                          }}
                        />
                      </View>
                    </DemoCard>

                    <DemoCard
                      name="Tooltip"
                      tag="SakugaTooltip"
                      how="Hover or tap the badge to pop a spring speech bubble."
                      said={saidTooltip}
                    >
                      <SakugaTooltip
                        text="Helpful hint!"
                        label="Help"
                      />
                    </DemoCard>
                  </View>
                </View>
              )}
            </If>

            {/* SECTION 3: 38 KATAKANA SFX WALL */}
            <If when={showSfx()}>
              {() => (
                <View ref={sfxSectionNode} style={{ gap: 12, paddingTop: 10 }}>
                  <View style={{ flexDirection: "row", alignItems: "baseline", gap: 10 }}>
                    <Text
                      style={{
                        fontSize: 20,
                        fontWeight: 800,
                        color: sakugaTokens().ink,
                      }}
                      value="Brushed & Potrace-Traced Katakana SFX"
                    />
                    <Text
                      style={{
                        fontSize: 13,
                        color: sakugaTokens().dim,
                      }}
                      value="38 vector manga sound-effect words — tap any word to pop it live"
                    />
                  </View>

                  <View
                    style={{
                      minHeight: 460,
                      borderWidth: 1.5,
                      borderColor: sakugaTokens().soft,
                      borderRadius: 18,
                      backgroundColor: sakugaTokens().card,
                      paddingTop: 18,
                      paddingBottom: 18,
                      paddingLeft: 18,
                      paddingRight: 18,
                      gap: 14,
                    }}
                  >
                    <Text
                      style={{
                        fontSize: 12.5,
                        fontWeight: 600,
                        color: sakugaTokens().dim,
                      }}
                      value={saidSfx()}
                    />
                    <If when={sfxMounted()}>
                      {() => (
                        <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 10 }}>
                          <Each of={SAKUGA_WORD_NAMES} key={(w) => w}>
                            {(word, idx) => (
                              <SfxChip
                                word={word()}
                                index={idx()}
                                warm={() => idx() < sfxWarmCount()}
                                onFire={(w) => saidSfx.set(`Fired katakana SFX: ${w}`)}
                              />
                            )}
                          </Each>
                        </View>
                      )}
                    </If>
                  </View>
                </View>
              )}
            </If>
          </View>
        </Scroll>
      </View>
    </SakugaProvider>
  );
}
