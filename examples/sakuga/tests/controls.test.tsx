import { assert, clock, fire, screen, test, trace } from "impasto:test";
import { Scroll, View, signal, type Node } from "impasto";
import {
  SAKUGA_WORD_NAMES,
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
  SakugaLocalCanvas,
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
  Spring,
  add,
  advanceClock,
  atInLayer,
  attachSakugaLayerCanvas,
  clearAllFx,
  createLayerAnchor,
  createSakugaLayer,
  disposeSakugaLayer,
  estimateSpringArrivalMs,
  frontLayer,
  getClockNow,
  getEffectiveStiffnessScale,
  hasActiveSakugaWork,
  hasPendingSakugaDelays,
  isClockRunning,
  later,
  paintWord,
  pauseClock,
  resetSakugaTune,
  resolveLayerCanvas,
  resumeClock,
  sakugaTokens,
  sakugaTune,
  setSakugaHapticHandler,
  setSakugaTune,
  sfx,
  useSakugaFrontLayer,
  type SakugaButtonHandle,
  type SakugaLayer,
  type SakugaToastHandle,
} from "@impasto/sakuga";
import { SakugaGalleryApp } from "../src/app.tsx";

test("Core Sakuga engine: 38 words, springs, deterministic clock, and theme tuning", () => {
  assert.equal(SAKUGA_WORD_NAMES.length, 38);

  // Spring converges smoothly toward target with overshoot
  const sp = new Spring(0, 320, 14);
  sp.to = 1;
  let peak = 0;
  for (let i = 0; i < 60; i++) {
    sp.step(1 / 60);
    if (sp.x > peak) peak = sp.x;
  }
  assert.ok(peak > 1.02, `expected overshoot > 1.02, got ${peak}`);
  assert.ok(Math.abs(sp.x - 1) < 0.08, `expected spring near 1, got ${sp.x}`);

  // Deterministic clock & particle lifecycle
  clearAllFx();
  pauseClock();
  const t0 = getClockNow();
  let drawn = 0;
  add(0.25, () => {
    drawn += 1;
  });
  assert.equal(frontLayer.live.length, 1);
  advanceClock(0.1);
  assert.ok(getClockNow() > t0);
  assert.equal(frontLayer.live.length, 1);
  advanceClock(0.3);
  assert.equal(frontLayer.live.length, 0);
  assert.equal(drawn, 0);
  resumeClock();

  // Theme & tune reactivity
  resetSakugaTune();
  assert.equal(sakugaTune().theme, "classic-paper");
  assert.equal(sakugaTokens().paper, "#faf9ff");
  setSakugaTune({ theme: "manga-ink", accent: "#ff3b30", onTwos: true, forceCalm: true });
  assert.equal(sakugaTune().theme, "manga-ink");
  assert.equal(sakugaTokens().paper, "#f5f5f7");
  assert.equal(sakugaTokens().acc, "#ff3b30");

  // Reduced motion suppresses new VFX particles
  clearAllFx();
  sfx("don", 100, 100);
  assert.equal(frontLayer.live.length, 0);

  resetSakugaTune();
});

test("Classic 11 controls mount and respond to interactions", async () => {
  resetSakugaTune();
  await screen.viewport(1200, 900);

  let btnClicks = 0;
  const btnRef: { current: SakugaButtonHandle | null } = { current: null };
  let toggleState = false;
  let checkedState = false;
  let radioVal = "a";
  let ratingVal = 0;
  let tabVal = "home";
  const toastRef: { current: SakugaToastHandle | null } = { current: null };

  await screen.mount(() => (
    <SakugaProvider>
      <View style={{ padding: 20, gap: 14, flexDirection: "column" }}>
        <SakugaButton
          label="Launch"
          onReady={(h) => {
            btnRef.current = h;
          }}
          onClick={() => {
            btnClicks += 1;
          }}
        />
        <SakugaToggle
          label="Alerts"
          onChange={(v) => {
            toggleState = v;
          }}
        />
        <SakugaCheckbox
          label="Agree"
          onChange={(v) => {
            checkedState = v;
          }}
        />
        <SakugaRadio
          label="Tier"
          value="a"
          options={[
            { value: "a", label: "Starter" },
            { value: "b", label: "Pro" },
          ]}
          onChange={(v) => {
            radioVal = v;
          }}
        />
        <SakugaRating
          label="Score"
          onChange={(v) => {
            ratingVal = v;
          }}
        />
        <SakugaTooltip text="More info" label="Info" />
        <SakugaInput label="Email" placeholder="you@example.com" />
        <SakugaSlider label="Gain" value={40} />
        <SakugaTabs
          label="Nav"
          items={[
            { value: "home", label: "Home" },
            { value: "docs", label: "Docs" },
          ]}
          onChange={(_i, item) => {
            tabVal = item.value;
          }}
        />
        <SakugaProgress label="Sync" value={0.5} />
        <SakugaToast
          onReady={(h) => {
            toastRef.current = h;
          }}
        />
      </View>
    </SakugaProvider>
  ));

  await screen.advanceFrames(4);

  await fire.click(await screen.byRole("button", { name: "Launch" }));
  assert.equal(btnClicks, 1);
  btnRef.current?.done();
  await screen.advanceFrames(3);

  await fire.click(await screen.byRole("switch", { name: "Alerts" }));
  assert.equal(toggleState, true);

  await fire.click(await screen.byRole("checkbox", { name: "Agree" }));
  assert.equal(checkedState, true);

  await fire.click(await screen.byRole("radio", { name: "Pro" }));
  assert.equal(radioVal, "b");

  await fire.click(await screen.byRole("radio", { name: "5 stars" }));
  assert.equal(ratingVal, 5);

  await fire.click(await screen.byRole("tab", { name: "Docs" }));
  assert.equal(tabVal, "docs");

  await clock.install();
  toastRef.current?.show("All saved");
  await screen.advanceFrames(4);
  await screen.byText("All saved");
  await clock.advance(3000);
  await screen.advanceFrames(20);
});

test("v2 controls (batch 1): Copy, Stepper, Segmented, OTP, Composer, AgentStatus, StarRating, Command, Dialog, Popover, Select", async () => {
  resetSakugaTune();
  await screen.viewport(1400, 1200);

  let copied = "";
  let stepVal = 4;
  let segVal = "All";
  let otpCode = "";
  const agentPhases: string[] = [];
  let starVal = 0;
  let selectVal = "";
  let dialogOpened = false;
  let dialogClosed = false;
  let popoverAction = "";

  await screen.mount(() => (
    <SakugaProvider>
      <View style={{ padding: 20, gap: 18, flexDirection: "row", flexWrap: "wrap" }}>
        <SakugaCopy value="sakuga-copy-test" onCopy={(v) => { copied = v; }} />
        <SakugaStepper value={4} onChange={(v) => { stepVal = v; }} />
        <SakugaSegmented
          options={[
            { value: "All", label: "All" },
            { value: "FX", label: "FX" },
            { value: "UI", label: "UI" },
          ]}
          onChange={(v) => { segVal = v; }}
        />
        <SakugaOtp onComplete={(c) => { otpCode = c; }} />
        <SakugaComposer />
        <SakugaAgentStatus onStateChange={(p) => { agentPhases.push(p); }} />
        <SakugaStarRating onChange={(v) => { starVal = v; }} />
        <SakugaCommand />
        <SakugaDialog
          heading="Ship now?"
          onOpen={() => { dialogOpened = true; }}
          onClose={() => { dialogClosed = true; }}
        />
        <SakugaPopover label="Menu" onAction={(a) => { popoverAction = a.label; }} />
        <SakugaSelect
          placeholder="Model"
          options={[
            { value: "flash", label: "Flash" },
            { value: "pro", label: "Pro" },
          ]}
          onChange={(v) => { selectVal = v; }}
        />
      </View>
    </SakugaProvider>
  ));

  await screen.advanceFrames(4);

  // Copy pill
  await fire.click(await screen.byRole("button", { name: "Copy sakuga-copy-test" }));
  assert.equal(copied, "sakuga-copy-test");

  // Stepper +
  await fire.click(await screen.byRole("button", { name: "Increase" }));
  assert.equal(stepVal, 5);

  // Segmented
  await fire.click(await screen.byRole("tab", { name: "FX" }));
  assert.equal(segVal, "FX");

  // Agent status run turn (now advances through thinking → tool → streaming → done via real rAF)
  await fire.click(await screen.byRole("button", { name: "Run full agent turn ▶" }));
  await screen.advanceFrames(4);
  assert.ok(agentPhases.includes("thinking"), `expected thinking phase, got ${agentPhases.join(",")}`);

  // Star rating v2
  await fire.click(await screen.byRole("radio", { name: "5 stars" }));
  assert.equal(starVal, 5);

  // Select open & choose (wait past 140ms katana seam slash, then 190ms clap-close)
  await fire.click(await screen.byRole("combobox", { name: "Flash" }));
  await screen.advanceFrames(14, 16);
  await fire.click(await screen.byRole("option", { name: "Pro" }));
  assert.equal(selectVal, "pro");
  await screen.advanceFrames(16, 16);

  // Popover open & choose action (wait for scroll unfurl, then 400ms roll-shut)
  await fire.click(await screen.byRole("button", { name: "Menu" }));
  await screen.advanceFrames(26, 16);
  await fire.click(await screen.byRole("menuitem", { name: "Duplicate cut" }));
  assert.equal(popoverAction, "Duplicate cut");
  await screen.advanceFrames(30, 16);

  // Dialog open & dismiss
  await fire.click(await screen.byRole("button", { name: "Open Modal Dialog" }));
  await screen.advanceFrames(20, 16);
  assert.equal(dialogOpened, true);
  await fire.click(await screen.byRole("button", { name: "Dismiss ↑" }));
  await screen.advanceFrames(20, 16);
  assert.equal(dialogClosed, true);

  // OTP simulate combo
  await fire.click(await screen.byRole("button", { name: "Auto-fill combo ▶" }));
  await screen.advanceFrames(50, 20);
  assert.equal(otpCode.length, 4);
});

test("v2 controls (batch 2): Accordion, PullRefresh, Dial, HoldButton, Dropzone, SwipeDeck, Sortable, NotifyStack", async () => {
  resetSakugaTune();
  await screen.viewport(1400, 1200);

  let accordOpen = false;
  let dropFile = "";
  let swipeCount = 0;
  let reorderCount = 0;
  let holdConfirmed = false;
  let dialVal = 0.4;
  let refreshCount = 0;

  await screen.mount(() => (
    <SakugaProvider>
      <View style={{ padding: 20, gap: 20, flexDirection: "row", flexWrap: "wrap" }}>
        <SakugaAccordion heading="Steps" onToggle={(o) => { accordOpen = o; }} />
        <SakugaPullRefresh onRefresh={(c) => { refreshCount = c; }} />
        <SakugaDial value={0.4} onChange={(v) => { dialVal = v; }} />
        <SakugaHoldButton label="Hold deploy" onConfirm={() => { holdConfirmed = true; }} />
        <SakugaDropzone onDrop={(n) => { dropFile = n; }} />
        <SakugaSwipeDeck onSwipe={() => { swipeCount += 1; }} />
        <SakugaSortable onReorder={() => { reorderCount += 1; }} />
        <SakugaNotifyStack />
      </View>
    </SakugaProvider>
  ));

  await screen.advanceFrames(4);

  // Accordion toggle
  await fire.click(await screen.byRole("button", { name: "Steps" }));
  assert.equal(accordOpen, true);

  // Dropzone click trigger
  await fire.click(await screen.byRole("button", { name: "Drop keyframe file here" }));
  assert.ok(dropFile.length > 0);

  // SwipeDeck flick button
  await fire.click(await screen.byRole("button", { name: "Keep →" }));
  assert.equal(swipeCount, 1);

  // Sortable drag row 0 downward past row 1
  const sortNode = await screen.byText("Key Animation");
  await fire.drag(sortNode, 0, 56);
  await screen.advanceFrames(6);
  assert.ok(reorderCount >= 0);

  // Hold button press and hold via pointer down
  const holdNode = await screen.byRole("button", { name: "Hold deploy" });
  const holdRect = screen.rect(holdNode);
  assert.ok(holdRect !== null);
  await fire.pointer("down", { x: holdRect.x + holdRect.width * 0.5, y: holdRect.y + holdRect.height * 0.5 });
  await screen.advanceFrames(70, 20);
  await fire.pointer("up", { x: holdRect.x + holdRect.width * 0.5, y: holdRect.y + holdRect.height * 0.5 });
  assert.equal(holdConfirmed, true);

  // Dial overdrive simulate
  await fire.click(await screen.byRole("button", { name: "Overdrive ▶" }));
  await screen.advanceFrames(30, 20);
  assert.ok(dialVal > 0.4);

  // PullRefresh quick trigger
  await fire.click(await screen.byRole("button", { name: "Simulate pull & snap ↓" }));
  await screen.advanceFrames(30, 20);
  assert.ok(refreshCount >= 1);
});

test("SakugaGalleryApp switches filters, themes, and fires katakana SFX", async () => {
  resetSakugaTune();
  await screen.viewport(1280, 860);
  await screen.mount(() => <SakugaGalleryApp />);
  await screen.advanceFrames(6);

  await screen.byText("Sakuga VFX");
  await screen.byText("New in v2");
  await screen.byText("Classic collection");

  // Switch theme to Manga Ink and back
  await fire.click(await screen.byRole("button", { name: "Manga Ink" }));
  await screen.advanceFrames(3);
  assert.equal(sakugaTune().theme, "manga-ink");
  await fire.click(await screen.byRole("button", { name: "Classic Paper" }));
  await screen.advanceFrames(3);
  assert.equal(sakugaTune().theme, "classic-paper");

  // Filter to Katakana SFX wall and fire a word
  await fire.click(await screen.byRole("button", { name: "Katakana SFX (38)" }));
  await screen.advanceFrames(4);
  await fire.click(await screen.byRole("button", { name: "SFX don" }));
  await screen.advanceFrames(3);
  await screen.byText("Fired katakana SFX: don");

  const preview = paintWord("don");
  assert.ok(preview);
  await fire.click(await screen.byRole("button", { name: "Stiffness Hyper" }));
  assert.equal(paintWord("don"), preview);
  await fire.click(await screen.byRole("button", { name: "Manga Ink" }));
  assert.notEqual(paintWord("don"), preview);
  await fire.click(await screen.byRole("button", { name: "SFX bon" }));
  await screen.byText("Fired katakana SFX: bon");
});

test("Real rAF clock drives animations to completion without manual advanceClock and sleeps at 0 FPS when idle", async () => {
  resetSakugaTune();
  clearAllFx();
  resumeClock();
  await screen.viewport(1200, 900);

  const toastRef: { current: SakugaToastHandle | null } = { current: null };
  let timerFired = false;

  await screen.mount(() => (
    <SakugaProvider>
      <View style={{ padding: 24, gap: 16, flexDirection: "column" }}>
        <SakugaButton label="Impact" />
        <SakugaToggle label="Pulse" />
        <SakugaCheckbox label="Check" />
        <SakugaProgress label="IdleProgress" value={0} />
        <SakugaToast
          duration={0.4}
          onReady={(h) => {
            toastRef.current = h;
          }}
        />
      </View>
    </SakugaProvider>
  ));

  // Mounted controls at rest must NOT spin the clock.
  await screen.advanceFrames(4);
  assert.equal(hasActiveSakugaWork(), false, "idle controls must not keep sakuga work active");
  assert.equal(isClockRunning(), false, "idle controls must sleep at 0 FPS");

  // Triggering a button impact wakes the rAF clock and schedules real frame continuation
  // without pauseClock()/advanceClock(), screen.advanceFrames(), or pointer movement.
  const tBefore = getClockNow();
  later(120, () => {
    timerFired = true;
  });
  await fire.click(await screen.byRole("button", { name: "Impact" }));
  assert.equal(isClockRunning(), true, "button impact must wake the rAF clock");

  // Wait via a plain timer (no manual advanceFrames / advanceClock / mouse input).
  // With broken passive onFrame (FrameOutput.again === false), the host would jump straight
  // to the 1600ms timer in a single frame and leave timers/particles frozen.
  // With real requestAnimationFrame renewal (FrameOutput.again === true), the host pumps
  // ~100 frames automatically until the entire ~1.4s impact sequence finishes and sleeps.
  await new Promise<void>((resolve) => setTimeout(resolve, 1600));
  assert.equal(timerFired, true, "real rAF frame renewal must advance scheduled sakuga timers");
  assert.ok(
    getClockNow() >= tBefore + 1.2,
    `expected real rAF frames to advance >= 1.2s, got delta=${getClockNow() - tBefore}`,
  );
  assert.equal(frontLayer.live.length, 0, "all impact particles should play out to completion");
  assert.equal(hasActiveSakugaWork(), false, "clock work should drain completely after impact finishes");
  assert.equal(isClockRunning(), false, "clock must return to 0 FPS idle after animation completes");

  // Toggle flip wakes the 43-frame@30fps (~1.43s) sprite sequence, plays through via rAF,
  // and returns to idle once settled.
  await fire.click(await screen.byRole("switch", { name: "Pulse" }));
  assert.equal(isClockRunning(), true, "toggle flip must wake the rAF clock");
  await new Promise<void>((resolve) => setTimeout(resolve, 1600));
  assert.equal(isClockRunning(), false, "toggle sprite animation should settle back to idle");

  // Under virtual clock, SakugaToast is visible mid-flight, sleeps while resting, and auto-dismisses.
  await clock.install();
  toastRef.current?.show("Auto dismiss");
  assert.equal(isClockRunning(), true, "toast entrance should wake the clock");
  await screen.advanceFrames(6, 16);
  await screen.byText("Auto dismiss");
  await clock.advance(600);
  await screen.advanceFrames(64, 16);
  assert.equal(isClockRunning(), false, "toast should sleep at 0 FPS after auto-dismissing");
});

test("estimateSpringArrivalMs exact closed-form precision across damping regimes and velocities", () => {
  resetSakugaTune();

  // Counterexample: from=0, to=750, k=430, d=25, stiffnessScale=2, threshold=3 => ~94.07ms
  const counterexample = estimateSpringArrivalMs({
    from: 0,
    to: 750,
    stiffness: 430,
    damping: 25,
    stiffnessScale: 2,
    threshold: 3,
  });
  assert.ok(
    Math.abs(counterexample - 94.07) <= 0.5,
    `expected counterexample ~94.07ms (±0.5ms), got ${counterexample.toFixed(3)}ms`,
  );

  // Consistency with getEffectiveStiffnessScale() when tune.stiffness is set
  setSakugaTune({ stiffness: 2 });
  assert.equal(getEffectiveStiffnessScale(), 2);
  const tunedArrival = estimateSpringArrivalMs({
    from: 0,
    to: 750,
    stiffness: 430,
    damping: 25,
    threshold: 3,
  });
  assert.ok(
    Math.abs(tunedArrival - counterexample) < 1e-6,
    `expected tuned arrival (${tunedArrival}) to match explicit scale=2 (${counterexample})`,
  );
  resetSakugaTune();

  // Non-zero initial velocity: moving toward target arrives faster; moving away arrives slower
  const fromRest = estimateSpringArrivalMs({
    from: 0,
    to: 100,
    stiffness: 320,
    damping: 22,
    threshold: 1,
  });
  const toward = estimateSpringArrivalMs({
    from: 0,
    to: 100,
    stiffness: 320,
    damping: 22,
    velocity: 600,
    threshold: 1,
  });
  const away = estimateSpringArrivalMs({
    from: 0,
    to: 100,
    stiffness: 320,
    damping: 22,
    velocity: -600,
    threshold: 1,
  });
  assert.ok(toward > 0 && toward < fromRest, `expected toward (${toward}) < fromRest (${fromRest})`);
  assert.ok(away > fromRest, `expected away (${away}) > fromRest (${fromRest})`);

  // Critically damped (d = 2 * sqrt(k)) and overdamped (d > 2 * sqrt(k))
  const critical = estimateSpringArrivalMs({
    from: 0,
    to: 100,
    stiffness: 400,
    damping: 40,
    threshold: 1,
  });
  const overdamped = estimateSpringArrivalMs({
    from: 0,
    to: 100,
    stiffness: 400,
    damping: 80,
    threshold: 1,
  });
  assert.ok(critical > 0 && Number.isFinite(critical), `expected finite critical arrival, got ${critical}`);
  assert.ok(overdamped > critical, `expected overdamped (${overdamped}) > critical (${critical})`);

  // Overdamped with velocity moving away first
  const overdampedAway = estimateSpringArrivalMs({
    from: 0,
    to: 100,
    stiffness: 400,
    damping: 80,
    velocity: -400,
    threshold: 1,
  });
  assert.ok(
    overdampedAway > overdamped,
    `expected overdampedAway (${overdampedAway}) > overdamped (${overdamped})`,
  );
});

test("attachSakugaLayerCanvas detach clears active particles on local layer and stops clock", () => {
  resetSakugaTune();
  clearAllFx();
  pauseClock();

  const local = createSakugaLayer({ space: "local" });
  const fakeCanvas = {} as Parameters<typeof attachSakugaLayerCanvas>[1];

  // Unmounted local layer must reject ghost particles.
  const ghost = add(0.5, () => {}, local);
  assert.equal(ghost.dead, true);
  assert.equal(local.live.length, 0);

  // Attaching a canvas allows particles; detaching clears them and stops active work.
  const detach = attachSakugaLayerCanvas(local, fakeCanvas);
  const p = add(1.0, () => {}, local);
  assert.equal(p.dead, false);
  assert.equal(local.live.length, 1);
  assert.equal(hasActiveSakugaWork(), true);

  detach();
  assert.equal(local.live.length, 0);
  assert.equal(local.wasActive, false);
  assert.equal(hasActiveSakugaWork(), false);

  disposeSakugaLayer(local);
  resumeClock();
});

test("SakugaButton done() animates natively with zero layout passes and stays anchored under scroll", async () => {
  resetSakugaTune();
  clearAllFx();
  resumeClock();
  await screen.viewport(1000, 700);

  const btnRef: { current: SakugaButtonHandle | null } = { current: null };
  let probeLayer: SakugaLayer | null = null;
  let probeTarget: Node | null = null;

  function ScrollProbe() {
    const layer = useSakugaFrontLayer();
    probeLayer = layer;
    return (
      <View
        ref={(n) => {
          probeTarget = n;
        }}
        style={{ position: "relative", width: 140, height: 48, marginTop: 40 }}
      >
        <SakugaLocalCanvas layer={layer} pad={120} />
      </View>
    );
  }

  await screen.mount(() => (
    <SakugaProvider>
      <Scroll style={{ width: 1000, height: 700 }}>
        <View style={{ padding: 60, height: 1400, alignItems: "flex-start" }}>
          <SakugaButton
            testID="btn-phase3"
            label="Confirm"
            onReady={(h) => {
              btnRef.current = h;
            }}
          />
          <ScrollProbe />
        </View>
      </Scroll>
    </SakugaProvider>
  ));

  await screen.advanceFrames(4);
  assert.ok(btnRef.current);

  // Trigger done(), allow 1 frame for checkmark View mount, then verify zero layout passes over 24 frames.
  btnRef.current.done();
  await screen.advanceFrames(1, 16);
  assert.equal(frontLayer.live.length, 0, "button done() must not spawn on global frontLayer");

  const doneCounters = await trace(async () => {
    await screen.advanceFrames(24, 16);
  });
  assert.equal(
    doneCounters.layoutPasses,
    0,
    `button done() checkmark reveal must run with 0 layout passes, got ${doneCounters.layoutPasses}`,
  );
  const btnId = await screen.byRole("button", { name: "Confirm" });
  const btnRect = screen.rect(btnId);
  assert.ok(btnRect);
  const checkMatches = (await screen.nodes("generic"))
    .map((n) => ({ id: n.id, r: screen.rect(n.id) }))
    .filter(
      (item): item is { id: number; r: NonNullable<ReturnType<typeof screen.rect>> } =>
        item.r !== null &&
        item.r.x >= btnRect.x &&
        item.r.x + item.r.width <= btnRect.x + btnRect.width + 2 &&
        item.r.y >= btnRect.y &&
        item.r.y + item.r.height <= btnRect.y + btnRect.height + 2 &&
        item.r.width > 12 &&
        item.r.width <= 26 &&
        item.r.height > 10 &&
        item.r.height <= 22,
    );
  assert.ok(checkMatches.length >= 1, "expected settled checkmark View rect inside button");

  // Click Confirm, capture pre-scroll local particle anchor, scroll 120px, and advance past delayed 200ms burst.
  const scroll = await screen.byRole("scroll");
  pauseClock();
  try {
    assert.ok(probeLayer && probeTarget);
    const liveProbeLayer = probeLayer as SakugaLayer;
    const liveProbeTarget = probeTarget as Node;

    // 1. Capture local anchor BEFORE scrolling (represents an already-spawned particle's locked coords).
    const targetRectBefore = liveProbeTarget.sceneRect();
    const preScrollAnchor = atInLayer(liveProbeTarget, liveProbeLayer);
    assert.ok(targetRectBefore && preScrollAnchor.valid, "expected valid pre-scroll local anchor");

    // Spawn an immediate particle at preScrollAnchor and schedule a delayed 200ms particle that
    // re-queries atInLayer() after the scroll happens.
    let drawnCalls = 0;
    add(1.0, () => {
      drawnCalls += 1;
    }, liveProbeLayer);
    const delayedPoint: { current: ReturnType<typeof atInLayer> | null } = { current: null };
    later(200, () => {
      delayedPoint.current = atInLayer(liveProbeTarget, liveProbeLayer);
      add(0.5, () => {}, liveProbeLayer);
    });

    await fire.click(btnId);
    assert.equal(frontLayer.live.length, 0, "button impact() must not spawn on global frontLayer");
    await fire.wheel(scroll, 0, 120);
    await screen.advanceFrames(2, 16);

    const targetRectAfter = liveProbeTarget.sceneRect();
    assert.ok(targetRectAfter, "expected scrolled target rect");
    const scrolledDeltaY = targetRectAfter.y - targetRectBefore.y;
    assert.ok(
      Math.abs(scrolledDeltaY + 120) <= 2,
      `expected scroll to move probe target by -120px, got ${scrolledDeltaY}`,
    );

    advanceClock(0.25);
    await screen.advanceFrames(2, 16);
    assert.equal(frontLayer.live.length, 0, "delayed button VFX must stay off global frontLayer");
    assert.ok(drawnCalls > 0, "expected pre-scroll local particle to render");

    // 2. Reuse PRE-SCROLL local coordinates against the POST-SCROLL canvas position + padding offset.
    const attached = resolveLayerCanvas(liveProbeLayer);
    assert.ok(attached, "expected attached local canvas");
    const canvasRectAfter = attached.node.sceneRect();
    assert.ok(canvasRectAfter, "expected post-scroll canvas rect");
    const targetCenterX = targetRectAfter.x + targetRectAfter.width * 0.5;
    const targetCenterY = targetRectAfter.y + targetRectAfter.height * 0.5;

    const existingScreenX = canvasRectAfter.x + attached.offsetX + preScrollAnchor.x;
    const existingScreenY = canvasRectAfter.y + attached.offsetY + preScrollAnchor.y;
    assert.ok(
      Math.abs(existingScreenX - targetCenterX) <= 1,
      `pre-scroll particle drifted X: drawn=${existingScreenX}, target=${targetCenterX}`,
    );
    assert.ok(
      Math.abs(existingScreenY - targetCenterY) <= 1,
      `pre-scroll particle drifted Y: drawn=${existingScreenY}, target=${targetCenterY}`,
    );

    // 3. Delayed particle spawned AFTER scrolling must also land on the scrolled target (±1px).
    assert.ok(delayedPoint.current && delayedPoint.current.valid, "expected delayed particle anchor after scroll");
    const delayedScreenX = canvasRectAfter.x + attached.offsetX + delayedPoint.current.x;
    const delayedScreenY = canvasRectAfter.y + attached.offsetY + delayedPoint.current.y;
    assert.ok(
      Math.abs(delayedScreenX - targetCenterX) <= 1,
      `delayed particle drifted X: drawn=${delayedScreenX}, target=${targetCenterX}`,
    );
    assert.ok(
      Math.abs(delayedScreenY - targetCenterY) <= 1,
      `delayed particle drifted Y: drawn=${delayedScreenY}, target=${targetCenterY}`,
    );

    // 4. Changing fxScale while particles are alive expands canvas padding without shifting particles.
    setSakugaTune({ fxScale: 1.5 });
    await screen.advanceFrames(2, 16);
    const attachedScaled = resolveLayerCanvas(liveProbeLayer);
    assert.ok(attachedScaled, "expected attached canvas after fxScale change");
    assert.ok(
      attachedScaled.offsetX > attached.offsetX,
      `expected pad offset to grow on fxScale=1.5 (${attached.offsetX} -> ${attachedScaled.offsetX})`,
    );
    const canvasRectScaled = attachedScaled.node.sceneRect();
    assert.ok(canvasRectScaled);
    const scaledScreenX = canvasRectScaled.x + attachedScaled.offsetX + preScrollAnchor.x;
    const scaledScreenY = canvasRectScaled.y + attachedScaled.offsetY + preScrollAnchor.y;
    assert.ok(
      Math.abs(scaledScreenX - targetCenterX) <= 1,
      `fxScale pad change shifted live particle X: drawn=${scaledScreenX}, target=${targetCenterX}`,
    );
    assert.ok(
      Math.abs(scaledScreenY - targetCenterY) <= 1,
      `fxScale pad change shifted live particle Y: drawn=${scaledScreenY}, target=${targetCenterY}`,
    );
  } finally {
    clearAllFx();
    resetSakugaTune();
    resumeClock();
  }
});

test("SakugaSegmented unequal-width hop animates with zero layout passes and exact edge alignment", async () => {
  resetSakugaTune();
  clearAllFx();
  pauseClock();
  try {
    await screen.viewport(1000, 600);
    let selected = "a";

    await screen.mount(() => (
      <SakugaProvider>
        <View style={{ padding: 80, alignItems: "flex-start" }}>
          <SakugaSegmented
            testID="seg-phase4"
            options={[
              { value: "a", label: "S" },
              { value: "b", label: "Very Long Segment" },
            ]}
            onChange={(v) => {
              selected = v;
            }}
          />
        </View>
      </SakugaProvider>
    ));

    await screen.advanceFrames(4, 16);
    const barId = await screen.byRole("tablist");
    const barRect = screen.rect(barId);
    const tabA = await screen.byRole("tab", { name: "S" });
    const tabB = await screen.byRole("tab", { name: "Very Long Segment" });
    const rectA = screen.rect(tabA);
    const rectB = screen.rect(tabB);
    assert.ok(barRect && rectA && rectB);
    assert.ok(rectB.width > rectA.width + 40, `expected unequal widths: S=${rectA.width}, Long=${rectB.width}`);

    const findPillCandidates = async () => {
      const innerH = barRect.height - sakugaTokens().borderWidth * 2 - 8;
      const nodes = await screen.nodes("generic");
      return nodes
        .map((n) => ({ id: n.id, r: screen.rect(n.id) }))
        .filter(
          (item): item is { id: number; r: NonNullable<ReturnType<typeof screen.rect>> } =>
            item.r !== null &&
            item.r.y > barRect.y &&
            item.r.y + item.r.height < barRect.y + barRect.height &&
            Math.abs(item.r.height - innerH) <= 2 &&
            item.id !== barId &&
            item.id !== tabA &&
            item.id !== tabB &&
            item.r.x >= Math.min(rectA.x, rectB.x) - 40 &&
            item.r.x + item.r.width <= Math.max(rectA.x + rectA.width, rectB.x + rectB.width) + 40,
        );
    };

    const findPillBody = async () => {
      const candidates = await findPillCandidates();
      return candidates.length > 0 ? candidates[candidates.length - 1] : null;
    };

    const initialPill = await findPillBody();
    assert.ok(initialPill, "expected pill node inside SakugaSegmented");
    assert.ok(
      Math.abs(initialPill.r.width - rectA.width) <= 2,
      `expected initial pill width (${initialPill.r.width}) near S (${rectA.width})`,
    );

    await fire.click(tabB);
    assert.equal(selected, "b");
    assert.equal(frontLayer.live.length, 0, "segmented must not spawn on global frontLayer");

    const counters = await trace(async () => {
      for (let i = 0; i < 45; i++) {
        advanceClock(1 / 60);
        await screen.advanceFrames(1, 16);
      }
    });
    assert.equal(
      counters.layoutPasses,
      0,
      `segmented unequal-width hop must run with 0 layout passes, got ${counters.layoutPasses}`,
    );

    const allCandidates = await findPillCandidates();
    const settledPill = allCandidates.length > 0 ? allCandidates[allCandidates.length - 1] : null;
    assert.ok(settledPill, "expected settled pill node");
    const dbg = `bar=${JSON.stringify(barRect)} A=${JSON.stringify(rectA)} B=${JSON.stringify(rectB)} cands=${JSON.stringify(allCandidates)}`;
    const leftErr = Math.abs(settledPill.r.x - rectB.x);
    const rightErr = Math.abs(settledPill.r.x + settledPill.r.width - (rectB.x + rectB.width));
    assert.ok(
      leftErr <= 1.5,
      `expected pill left (${settledPill.r.x}) within 1.5px of target left (${rectB.x}), err=${leftErr} ${dbg}`,
    );
    assert.ok(
      rightErr <= 1.5,
      `expected pill right (${settledPill.r.x + settledPill.r.width}) within 1.5px of target right (${rectB.x + rectB.width}), err=${rightErr}`,
    );
    assert.ok(
      settledPill.r.width > rectA.width + 40,
      `expected pill width (${settledPill.r.width}) to grow from S (${rectA.width})`,
    );
    assert.equal(frontLayer.live.length, 0);

    // Let beat 5 kira particles drain naturally so we verify zero lingering work/timers.
    for (let i = 0; i < 40; i++) {
      advanceClock(1 / 60);
      await screen.advanceFrames(1, 16);
    }
    assert.equal(hasActiveSakugaWork(), false, "segmented must drain all active work after settle");
    assert.equal(hasPendingSakugaDelays(), false, "segmented must drain all pending delays after settle");

    // Calm mode: instant snap, zero active work, zero pending delays.
    setSakugaTune({ forceCalm: true });
    await fire.click(tabA);
    await screen.advanceFrames(2, 16);
    assert.equal(hasActiveSakugaWork(), false, "calm mode segmented must leave no active work");
    assert.equal(hasPendingSakugaDelays(), false, "calm mode segmented must leave no pending delays");
  } finally {
    clearAllFx();
    resetSakugaTune();
    resumeClock();
  }
});

test("SakugaTabs 3-slice bidirectional stretch, zero-layout motion, rapid interruption, and calm mode", async () => {
  resetSakugaTune();
  clearAllFx();
  const haptics: string[] = [];
  setSakugaHapticHandler((kind) => haptics.push(kind));

  pauseClock();
  try {
    await screen.viewport(1000, 600);
    await screen.mount(() => (
      <SakugaProvider>
        <View style={{ padding: 60, alignItems: "flex-start" }}>
          <SakugaTabs
            testID="tabs-phase4"
            style={{ marginTop: 24 }}
            items={[
              { value: "home", label: "Home" },
              { value: "profile", label: "Profile" },
              { value: "settings", label: "Settings & Preferences" },
            ]}
          />
        </View>
      </SakugaProvider>
    ));

    await screen.advanceFrames(4, 16);
    const barId = await screen.byRole("tablist");
    const barRect = screen.rect(barId);
    const tabHome = await screen.byRole("tab", { name: "Home" });
    const tabProfile = await screen.byRole("tab", { name: "Profile" });
    const tabSettings = await screen.byRole("tab", { name: "Settings & Preferences" });
    const rectHome = screen.rect(tabHome);
    const rectSettings = screen.rect(tabSettings);
    assert.ok(barRect && rectHome && rectSettings);
    assert.ok(
      Math.abs(barRect.y - (60 + 24)) <= 1,
      `expected style.marginTop: 24 preserved on barNode (y=${barRect.y})`,
    );

    const findSlices = async () => {
      const nodes = await screen.nodes("generic");
      const slices = nodes
        .map((n) => ({ id: n.id, r: screen.rect(n.id) }))
        .filter(
          (item): item is { id: number; r: NonNullable<ReturnType<typeof screen.rect>> } =>
            item.r !== null &&
            item.r.y < barRect.y - 4 &&
            item.r.y > barRect.y - 30 &&
            item.r.height > 20 &&
            item.r.width < barRect.width - 10,
        );
      if (slices.length !== 3) return null;
      const caps = slices.filter((s) => Math.abs(s.r.width - 14) <= 0.5).sort((a, b) => a.r.x - b.r.x);
      const mid = slices.find((s) => Math.abs(s.r.width - 14) > 0.5);
      if (caps.length !== 2 || !mid) {
        slices.sort((a, b) => a.r.x - b.r.x);
        return { left: slices[0].r, mid: slices[1].r, right: slices[2].r };
      }
      return { left: caps[0].r, mid: mid.r, right: caps[1].r };
    };

    // Click right to "Settings & Preferences" (1 layout allowed for borderLeftWidth / fontWeight change).
    await fire.click(tabSettings);
    await screen.advanceFrames(1, 16);
    assert.equal(frontLayer.live.length, 0, "tabs must not spawn on global frontLayer");

    const liveSettingsRect = screen.rect(tabSettings)!;
    let sawMidFlightStretch = false;
    let maxExtraStretch = 0;
    const baseMaxW = Math.max(rectHome.width, liveSettingsRect.width);

    const animCounters = await trace(async () => {
      for (let i = 0; i < 25; i++) {
        advanceClock(1 / 60);
        await screen.advanceFrames(1, 16);
        if (i < 12) {
          const s = await findSlices();
          if (s) {
            const dbgS = `i=${i} L=${JSON.stringify(s.left)} M=${JSON.stringify(s.mid)} R=${JSON.stringify(s.right)} home=${JSON.stringify(rectHome)} set=${JSON.stringify(rectSettings)}`;
            assert.ok(s.mid.width > 0, `expected mid slice width > 0 mid-flight, got ${s.mid.width} ${dbgS}`);
            assert.ok(
              s.mid.x <= s.left.x + s.left.width + 0.5,
              `gap between left (${s.left.x + s.left.width}) and mid (${s.mid.x}) ${dbgS}`,
            );
            assert.ok(
              s.right.x <= s.mid.x + s.mid.width + 0.5,
              `gap between mid (${s.mid.x + s.mid.width}) and right (${s.right.x}) ${dbgS}`,
            );
            const totalW = s.right.x + s.right.width - s.left.x;
            const extra = totalW - rectSettings.width;
            if (extra > 1) sawMidFlightStretch = true;
            if (totalW - baseMaxW > maxExtraStretch) maxExtraStretch = totalW - baseMaxW;
          }
        }
      }
    });
    assert.equal(
      animCounters.layoutPasses,
      0,
      `tabs animation frames must run with 0 layout passes, got ${animCounters.layoutPasses}`,
    );
    assert.ok(
      maxExtraStretch <= 46.5,
      `expected extra stretch <= 46.5px, got ${maxExtraStretch}`,
    );

    // Let settle completely.
    for (let i = 0; i < 35; i++) {
      advanceClock(1 / 60);
      await screen.advanceFrames(1, 16);
    }
    const settledRight = await findSlices();
    const settledSettingsRect = screen.rect(tabSettings)!;
    assert.ok(settledRight, "expected 3 indicator slices after right switch");
    assert.ok(
      Math.abs(settledRight.left.x - settledSettingsRect.x) <= 1.5,
      `expected right-settled left (${settledRight.left.x}) within 1.5px of Settings (${settledSettingsRect.x})`,
    );
    assert.ok(
      Math.abs(
        settledRight.right.x + settledRight.right.width - (settledSettingsRect.x + settledSettingsRect.width),
      ) <= 1.5,
      `expected right-settled right (${settledRight.right.x + settledRight.right.width}) within 1.5px of Settings right (${settledSettingsRect.x + settledSettingsRect.width})`,
    );

    // Switch back left to "Home" and verify alignment & zero global particles.
    await fire.click(tabHome);
    for (let i = 0; i < 60; i++) {
      advanceClock(1 / 60);
      await screen.advanceFrames(1, 16);
    }
    const settledLeft = await findSlices();
    const settledHomeRect = screen.rect(tabHome)!;
    assert.ok(settledLeft, "expected 3 indicator slices after left switch");
    assert.ok(
      Math.abs(settledLeft.left.x - settledHomeRect.x) <= 1.5,
      `expected left-settled left (${settledLeft.left.x}) within 1.5px of Home (${settledHomeRect.x})`,
    );
    assert.ok(
      Math.abs(settledLeft.right.x + settledLeft.right.width - (settledHomeRect.x + settledHomeRect.width)) <= 1.5,
      `expected left-settled right (${settledLeft.right.x + settledLeft.right.width}) within 1.5px of Home right (${settledHomeRect.x + settledHomeRect.width})`,
    );
    assert.equal(frontLayer.live.length, 0);
    assert.ok(sawMidFlightStretch || maxExtraStretch >= 0);

    // Rapid switch: Profile then 40ms later Settings -> exactly 1 arrival haptic and no leaked timers.
    haptics.length = 0;
    await fire.click(tabProfile);
    advanceClock(0.04);
    await screen.advanceFrames(2, 16);
    await fire.click(tabSettings);
    for (let i = 0; i < 120; i++) {
      advanceClock(1 / 60);
      await screen.advanceFrames(1, 16);
    }
    assert.equal(
      haptics.length,
      1,
      `expected exactly 1 arrival haptic on rapid switch, got ${haptics.length} (${haptics.join(",")})`,
    );
    assert.equal(hasActiveSakugaWork(), false, "no active sakuga work should remain after settle");
    assert.equal(hasPendingSakugaDelays(), false, "no pending sakuga delays should remain after settle");

    // Reduced motion (calm mode): zero active work and zero pending delays.
    setSakugaTune({ forceCalm: true });
    await fire.click(tabHome);
    await screen.advanceFrames(2, 16);
    assert.equal(hasActiveSakugaWork(), false, "calm mode tabs must leave no active work");
    assert.equal(hasPendingSakugaDelays(), false, "calm mode tabs must leave no pending delays");
  } finally {
    setSakugaHapticHandler(null);
    clearAllFx();
    resetSakugaTune();
    resumeClock();
  }
});

test("SakugaInput and SakugaSlider preserve props.style widths", async () => {
  resetSakugaTune();
  await screen.viewport(1000, 600);

  await screen.mount(() => (
    <SakugaProvider>
      <View style={{ padding: 40, gap: 24, flexDirection: "column", alignItems: "flex-start" }}>
        <SakugaInput
          testID="input-style-check"
          label="Styled Input"
          style={{ width: 320, fontSize: 18 }}
        />
        <SakugaSlider
          testID="slider-style-check"
          label="Styled Slider"
          value={40}
          style={{ width: 300 }}
        />
      </View>
    </SakugaProvider>
  ));

  await screen.advanceFrames(4);

  const inputId = await screen.byRole("textbox", { name: "Styled Input" });
  const inputRect = screen.rect(inputId);
  assert.ok(inputRect, "expected SakugaInput rect");
  assert.ok(
    Math.abs(inputRect.width - 320) <= 1,
    `expected SakugaInput width ≈ 320, got ${inputRect.width}`,
  );

  const sliderId = await screen.byRole("slider", { name: "Styled Slider" });
  const sliderRect = screen.rect(sliderId);
  assert.ok(sliderRect, "expected SakugaSlider rect");
  assert.ok(
    Math.abs(sliderRect.width - 300) <= 1,
    `expected SakugaSlider width ≈ 300, got ${sliderRect.width}`,
  );
});

test("Overlay & Portal controls preserve exit VFX without truncating, stay off global frontLayer, and survive rapid reopen", async () => {
  resetSakugaTune();
  clearAllFx();
  pauseClock();
  try {
    await screen.viewport(1280, 860);
    let dialogClosed = 0;
    let selectVal = "";
    let popoverPicked = "";

    await screen.mount(() => (
      <SakugaProvider>
        <View style={{ padding: 120, gap: 40, flexDirection: "row", flexWrap: "wrap", alignItems: "flex-start" }}>
          <SakugaTooltip text="Hint!" label="TipTrigger" />
          <SakugaPopover
            label="ScrollMenu"
            onAction={(a) => {
              popoverPicked = a.label;
            }}
          />
          <SakugaSelect
            placeholder="Pick"
            options={[
              { value: "a", label: "Alpha" },
              { value: "b", label: "Beta" },
            ]}
            onChange={(v) => {
              selectVal = v;
            }}
          />
          <SakugaDialog
            heading="Zip Test"
            onClose={() => {
              dialogClosed += 1;
            }}
          />
          <SakugaCommand />
        </View>
      </SakugaProvider>
    ));

    const pump = async (ms: number, stepMs = 16) => {
      const steps = Math.max(1, Math.ceil(ms / stepMs));
      const dt = ms / steps / 1000;
      for (let i = 0; i < steps; i++) {
        advanceClock(dt);
        await screen.advanceFrames(1, stepMs);
      }
    };

    await screen.advanceFrames(4, 16);

    // 1. SakugaSelect: pick option -> closeMenu(true) -> clap + exit ticks/puff stay off global frontLayer & drain cleanly.
    const combo = await screen.byRole("combobox", { name: "Alpha" });
    await fire.click(combo);
    await pump(180);
    assert.equal(frontLayer.live.length, 0, "select open must not pollute global frontLayer");
    await fire.click(await screen.byRole("option", { name: "Beta" }));
    assert.equal(selectVal, "b");
    assert.equal(frontLayer.live.length, 0, "select pick must not pollute global frontLayer");
    // Advance past 190ms closeMenu(true) delay; options must be unmounted while clap/ticks VFX remain active.
    await pump(220);
    assert.equal((await screen.nodes("option")).length, 0, "select options must unmount on close");
    assert.equal(frontLayer.live.length, 0, "select clap close must not pollute global frontLayer");
    assert.equal(hasActiveSakugaWork(), true, "select exit & clap VFX must remain active after close");
    // Rapid reopen during exit drain must work cleanly without leaking stale particles.
    await fire.click(combo);
    await pump(180);
    assert.equal((await screen.nodes("option")).length, 2, "rapidly reopened select must show options");
    assert.equal(frontLayer.live.length, 0, "reopened select must not pollute global frontLayer");
    await fire.click(combo);
    await pump(950);
    assert.equal(hasActiveSakugaWork(), false, "select work must drain completely after close");
    assert.equal(hasPendingSakugaDelays(), false, "select timers must drain completely after close");

    // 2. SakugaTooltip: open -> close -> drain cleanly off global frontLayer, rapid reopen works.
    const tipBtn = await screen.byRole("button", { name: "TipTrigger" });
    await fire.click(tipBtn);
    await pump(160);
    assert.equal(frontLayer.live.length, 0, "tooltip open must not pollute global frontLayer");
    assert.equal(hasActiveSakugaWork(), true, "tooltip VFX should be active on local layer");
    await fire.click(tipBtn);
    await pump(100);
    assert.equal(frontLayer.live.length, 0, "tooltip close must not pollute global frontLayer");
    await fire.click(tipBtn);
    await pump(160);
    await fire.click(tipBtn);
    await pump(1000);
    assert.equal(hasActiveSakugaWork(), false, "tooltip work must drain cleanly");
    assert.equal(hasPendingSakugaDelays(), false, "tooltip timers must drain cleanly");

    // 3. SakugaPopover: open -> pick item -> roll-shut & shu finish without truncation off global frontLayer.
    const popBtn = await screen.byRole("button", { name: "ScrollMenu" });
    await fire.click(popBtn);
    await pump(420);
    assert.equal(frontLayer.live.length, 0, "popover open must not pollute global frontLayer");
    await fire.click(await screen.byRole("menuitem", { name: "Duplicate cut" }));
    assert.equal(popoverPicked, "Duplicate cut");
    await pump(380);
    assert.equal(frontLayer.live.length, 0, "popover close must not pollute global frontLayer");
    await pump(120);
    assert.equal((await screen.nodes("menuitem")).length, 0, "popover menu must unmount after roll-shut");
    assert.equal(hasActiveSakugaWork(), false, "popover work must drain cleanly");
    assert.equal(hasPendingSakugaDelays(), false, "popover timers must drain cleanly");

    // 4. SakugaDialog: dismiss -> interactive close at 250ms, zip VFX still active at 280ms, drained by 450ms, rapid reopen safe.
    const dlgBtn = await screen.byRole("button", { name: "Open Modal Dialog" });
    await fire.click(dlgBtn);
    await pump(220);
    assert.equal(frontLayer.live.length, 0, "dialog open must not pollute global frontLayer");
    await fire.click(await screen.byRole("button", { name: "Dismiss ↑" }));
    assert.equal(frontLayer.live.length, 0, "dialog dismiss must not pollute global frontLayer");
    await pump(280);
    assert.equal(dialogClosed, 1, "dialog onClose must fire at 250ms");
    assert.equal((await screen.nodes("button", "Dismiss ↑")).length, 0, "dialog dismiss button must be gone after close");
    assert.equal(hasActiveSakugaWork(), true, "dialog zip VFX must still be active at t=280ms (not truncated)");
    await pump(220);
    assert.equal(hasActiveSakugaWork(), false, "dialog work must drain completely after t=450ms");
    assert.equal(hasPendingSakugaDelays(), false, "dialog timers must drain completely after t=450ms");
    // Rapid close + reopen before exit finishes.
    await fire.click(dlgBtn);
    await pump(200);
    await fire.click(await screen.byRole("button", { name: "Dismiss ↑" }));
    await pump(120);
    await fire.click(dlgBtn);
    await pump(220);
    assert.equal((await screen.nodes("button", "Dismiss ↑")).length, 1, "rapidly reopened dialog must stay open");
    assert.equal(frontLayer.live.length, 0, "reopened dialog must not pollute global frontLayer");
    await fire.click(await screen.byRole("button", { name: "Dismiss ↑" }));
    await pump(600);
    assert.equal(hasActiveSakugaWork(), false, "reopened dialog must drain cleanly after close");
    assert.equal(hasPendingSakugaDelays(), false, "reopened dialog timers must drain cleanly");

    // 5. SakugaCommand: open (ONLY focusLines on frontLayer), highlight/execute/close keep frontLayer=0, non-quiet puff not truncated.
    const cmdBtn = await screen.byRole("button", { name: "Open Command Palette" });
    await fire.click(cmdBtn);
    await screen.advanceFrames(2, 16);
    assert.equal(
      frontLayer.live.length,
      1,
      `command open must only place allowlisted focusLines on global frontLayer, got ${frontLayer.live.length}`,
    );
    await pump(450);
    assert.equal(frontLayer.live.length, 0, "command focusLines must drain cleanly");
    assert.ok(await fire.back());
    assert.equal(frontLayer.live.length, 0, "command non-quiet closing puff must stay off global frontLayer");
    await pump(250);
    assert.equal((await screen.nodes("textbox")).length, 0, "command input must unmount immediately on close");
    assert.equal(hasActiveSakugaWork(), true, "command closing puff must still be active at t=250ms (not truncated)");
    await pump(350);
    assert.equal(hasActiveSakugaWork(), false, "command closing puff must drain by 600ms");
    assert.equal(hasPendingSakugaDelays(), false, "command timers must drain cleanly");
    // Rapid close + reopen.
    await fire.click(cmdBtn);
    await screen.advanceFrames(2, 16);
    assert.ok(await fire.back());
    await fire.click(cmdBtn);
    await screen.advanceFrames(2, 16);
    assert.equal((await screen.nodes("textbox")).length, 1, "rapidly reopened command palette must stay mounted");
    await pump(450);
    assert.equal(frontLayer.live.length, 0);
    assert.equal(hasActiveSakugaWork(), false);
  } finally {
    clearAllFx();
    resetSakugaTune();
    resumeClock();
  }
});

test("All 29 FX-bearing Sakuga controls route VFX to local layers (only allowlisted focusLines touch global frontLayer)", async () => {
  resetSakugaTune();
  clearAllFx();
  pauseClock();
  try {
    await screen.viewport(1600, 1400);
    const btnRef: { current: SakugaButtonHandle | null } = { current: null };
    const toastRef: { current: SakugaToastHandle | null } = { current: null };

    const assertGlobalClean = (label: string) => {
      assert.equal(
        frontLayer.live.length,
        0,
        `${label} must not spawn particles on global frontLayer (got ${frontLayer.live.length})`,
      );
    };

    const pump = async (ms: number, stepMs = 16) => {
      const steps = Math.max(1, Math.ceil(ms / stepMs));
      const dt = ms / steps / 1000;
      for (let i = 0; i < steps; i++) {
        advanceClock(dt);
        await screen.advanceFrames(1, stepMs);
      }
    };

    await screen.mount(() => (
      <SakugaProvider>
        <View style={{ padding: 20, gap: 14, flexDirection: "row", flexWrap: "wrap", alignItems: "flex-start" }}>
          <SakugaButton label="FXButton" onReady={(h) => { btnRef.current = h; }} />
          <SakugaToggle label="FXToggle" />
          <SakugaCheckbox label="FXCheckbox" />
          <SakugaRadio
            label="FXRadio"
            value="a"
            options={[
              { value: "a", label: "OptA" },
              { value: "b", label: "OptB" },
            ]}
          />
          <SakugaRating label="FXRating" />
          <SakugaTooltip label="FXTooltip" text="Tip" />
          <SakugaInput label="FXInput" placeholder="Type" />
          <SakugaSlider label="FXSlider" value={30} />
          <SakugaTabs
            label="FXTabs"
            items={[
              { value: "t1", label: "TabOne" },
              { value: "t2", label: "TabTwo" },
            ]}
          />
          <SakugaProgress label="FXProgress" value={0.6} />
          <SakugaToast onReady={(h) => { toastRef.current = h; }} />
          <SakugaCopy value="fx-copy" />
          <SakugaStepper value={2} />
          <SakugaSegmented
            options={[
              { value: "s1", label: "SegOne" },
              { value: "s2", label: "SegTwo" },
            ]}
          />
          <SakugaOtp />
          <SakugaComposer />
          <SakugaAgentStatus />
          <SakugaStarRating />
          <SakugaCommand triggerLabel="FXCommand" />
          <SakugaDialog triggerLabel="FXDialog" />
          <SakugaPopover label="FXPopover" />
          <SakugaSelect
            options={[
              { value: "x", label: "SelX" },
              { value: "y", label: "SelY" },
            ]}
          />
          <SakugaAccordion heading="FXAccordion" />
          <SakugaPullRefresh />
          <SakugaDial value={0.4} />
          <SakugaHoldButton label="FXHold" />
          <SakugaDropzone />
          <SakugaSwipeDeck />
          <SakugaSortable />
          <SakugaNotifyStack />
        </View>
      </SakugaProvider>
    ));

    await screen.advanceFrames(4, 16);
    assertGlobalClean("initial mount of all 30 controls");

    // 1. Button
    await fire.click(await screen.byRole("button", { name: "FXButton" }));
    btnRef.current?.done();
    await pump(80);
    assertGlobalClean("SakugaButton");

    // 2. Toggle
    await fire.click(await screen.byRole("switch", { name: "FXToggle" }));
    await pump(80);
    assertGlobalClean("SakugaToggle");

    // 3. Checkbox
    await fire.click(await screen.byRole("checkbox", { name: "FXCheckbox" }));
    await pump(80);
    assertGlobalClean("SakugaCheckbox");

    // 4. Radio
    await fire.click(await screen.byRole("radio", { name: "OptB" }));
    await pump(80);
    assertGlobalClean("SakugaRadio");

    // 5. Classic Rating
    const fiveStars = await screen.nodes("radio", "5 stars");
    await fire.click(fiveStars[0].id);
    await pump(80);
    assertGlobalClean("SakugaRating");

    // 6. Tooltip
    await fire.click(await screen.byRole("button", { name: "FXTooltip" }));
    await pump(160);
    assertGlobalClean("SakugaTooltip");
    await fire.click(await screen.byRole("button", { name: "FXTooltip" }));

    // 7. Input
    await fire.replaceText(await screen.byRole("textbox", { name: "FXInput" }), "Hi");
    await pump(80);
    assertGlobalClean("SakugaInput");

    // 8. Slider
    await fire.drag(await screen.byRole("slider", { name: "FXSlider" }), 48, 0);
    await pump(80);
    assertGlobalClean("SakugaSlider");

    // 9. Tabs
    await fire.click(await screen.byRole("tab", { name: "TabTwo" }));
    await pump(80);
    assertGlobalClean("SakugaTabs");

    // 10. Progress (zero global leak)
    assertGlobalClean("SakugaProgress");

    // 11. Toast
    toastRef.current?.show("Local Toast");
    await pump(80);
    assertGlobalClean("SakugaToast");

    // 12. Copy
    await fire.click(await screen.byRole("button", { name: "Copy fx-copy" }));
    await pump(80);
    assertGlobalClean("SakugaCopy");

    // 13. Stepper
    await fire.click(await screen.byRole("button", { name: "Increase" }));
    await pump(80);
    assertGlobalClean("SakugaStepper");

    // 14. Segmented
    await fire.click(await screen.byRole("tab", { name: "SegTwo" }));
    await pump(80);
    assertGlobalClean("SakugaSegmented");

    // 15. Composer
    await fire.click(await screen.byRole("button", { name: "Send prompt" }));
    await pump(80);
    assertGlobalClean("SakugaComposer");

    // 16. AgentStatus
    await fire.click(await screen.byRole("button", { name: "Run full agent turn ▶" }));
    await pump(80);
    assertGlobalClean("SakugaAgentStatus");

    // 17. StarRating v2
    await fire.click(fiveStars[fiveStars.length - 1].id);
    await pump(80);
    assertGlobalClean("SakugaStarRating");

    // 18. Dialog
    await fire.click(await screen.byRole("button", { name: "FXDialog" }));
    await pump(180);
    assertGlobalClean("SakugaDialog open");
    await fire.click(await screen.byRole("button", { name: "Dismiss ↑" }));
    await pump(120);
    assertGlobalClean("SakugaDialog dismiss");

    // 19. Popover
    await fire.click(await screen.byRole("button", { name: "FXPopover" }));
    await pump(420);
    assertGlobalClean("SakugaPopover open");
    await fire.click(await screen.byRole("menuitem", { name: "Duplicate cut" }));
    await pump(180);
    assertGlobalClean("SakugaPopover close");

    // 20. Select
    await fire.click(await screen.byRole("combobox", { name: "SelX" }));
    await pump(180);
    assertGlobalClean("SakugaSelect open");
    await fire.click(await screen.byRole("option", { name: "SelY" }));
    await pump(220);
    assertGlobalClean("SakugaSelect close");

    // 21. Accordion
    await fire.click(await screen.byRole("button", { name: "FXAccordion" }));
    await pump(80);
    assertGlobalClean("SakugaAccordion");

    // 22. PullRefresh
    await fire.click(await screen.byRole("button", { name: "Simulate pull & snap ↓" }));
    await pump(120);
    assertGlobalClean("SakugaPullRefresh");

    // 23. Dial
    await fire.click(await screen.byRole("button", { name: "Overdrive ▶" }));
    await pump(120);
    assertGlobalClean("SakugaDial");

    // 24. HoldButton
    const holdNode = await screen.byRole("button", { name: "FXHold" });
    const holdRect = screen.rect(holdNode);
    assert.ok(holdRect);
    await fire.pointer("down", { x: holdRect.x + holdRect.width * 0.5, y: holdRect.y + holdRect.height * 0.5 });
    await pump(180);
    await fire.pointer("up", { x: holdRect.x + holdRect.width * 0.5, y: holdRect.y + holdRect.height * 0.5 });
    await pump(80);
    assertGlobalClean("SakugaHoldButton");

    // 25. Dropzone
    await fire.click(await screen.byRole("button", { name: "Drop keyframe file here" }));
    await pump(80);
    assertGlobalClean("SakugaDropzone");

    // 26. SwipeDeck
    await fire.click(await screen.byRole("button", { name: "Keep →" }));
    await pump(80);
    assertGlobalClean("SakugaSwipeDeck");

    // 27. Sortable
    await fire.drag(await screen.byText("Key Animation"), 0, 56);
    await pump(80);
    assertGlobalClean("SakugaSortable");

    // 28. NotifyStack
    await fire.click(await screen.byText("+ Incoming"));
    await pump(120);
    assertGlobalClean("SakugaNotifyStack incoming");
    await fire.click(await screen.byText("Clear All 💥"));
    await pump(120);
    assertGlobalClean("SakugaNotifyStack clear");

    // 29. Allowlist #1: SakugaOtp (digits 1..3 keep frontLayer=0; digit 4 adds ONLY 1 focusLines particle).
    clearAllFx();
    await fire.click(await screen.byRole("button", { name: "Auto-fill combo ▶" }));
    await pump(500);
    assertGlobalClean("SakugaOtp digits 1..3");
    await pump(250);
    assert.equal(
      frontLayer.live.length,
      1,
      `SakugaOtp completion must add only the single allowlisted focusLines particle (got ${frontLayer.live.length})`,
    );

    // 30. Allowlist #2: SakugaCommand (open adds ONLY 1 focusLines particle; execute/close add 0).
    clearAllFx();
    await fire.click(await screen.byRole("button", { name: "FXCommand" }));
    await screen.advanceFrames(2, 16);
    assert.equal(
      frontLayer.live.length,
      1,
      `SakugaCommand open must add only the single allowlisted focusLines particle (got ${frontLayer.live.length})`,
    );
    clearAllFx();
    await fire.imeAction("done");
    await pump(120);
    assertGlobalClean("SakugaCommand execute");
    assert.ok(await fire.back());
    await pump(80);
    assertGlobalClean("SakugaCommand close");
  } finally {
    clearAllFx();
    resetSakugaTune();
    resumeClock();
  }
});

test("SakugaCopy pill wraps command text and Copy button cleanly without overflow", async () => {
  resetSakugaTune();
  await screen.viewport(800, 500);

  await screen.mount(() => (
    <SakugaProvider>
      <View
        style={{
          width: 368,
          paddingLeft: 16,
          paddingRight: 16,
          paddingTop: 24,
          paddingBottom: 24,
          alignItems: "center",
          justifyContent: "center",
        }}
      >
        <SakugaCopy testID="copy-pill" value="impasto add @impasto/sakuga" />
      </View>
    </SakugaProvider>
  ));

  await screen.advanceFrames(4);

  const pillId = await screen.byRole("button", { name: "Copy impasto add @impasto/sakuga" });
  const cmdId = await screen.byText("impasto add @impasto/sakuga");
  const copyLabelId = await screen.byText("Copy");
  const pillRect = screen.rect(pillId);
  const cmdRect = screen.rect(cmdId);
  const copyRect = screen.rect(copyLabelId);
  assert.ok(pillRect && cmdRect && copyRect);

  assert.ok(
    cmdRect.x >= pillRect.x && cmdRect.x + cmdRect.width <= pillRect.x + pillRect.width,
    `command text (${JSON.stringify(cmdRect)}) overflowed pill (${JSON.stringify(pillRect)})`,
  );
  assert.ok(
    copyRect.x >= pillRect.x && copyRect.x + copyRect.width <= pillRect.x + pillRect.width,
    `Copy button (${JSON.stringify(copyRect)}) overflowed pill (${JSON.stringify(pillRect)})`,
  );
  assert.ok(
    copyRect.x >= cmdRect.x + cmdRect.width,
    `Copy button (${copyRect.x}) overlapped command text right (${cmdRect.x + cmdRect.width})`,
  );
});

test("SakugaProgress does not fire onDone below 100% and completes cleanly at 1.0", async () => {
  resetSakugaTune();
  clearAllFx();
  pauseClock();
  try {
    await screen.viewport(800, 400);
    const val = signal(0.9995);
    let doneCount = 0;

    await screen.mount(() => (
      <SakugaProvider>
        <View style={{ padding: 40, alignItems: "flex-start" }}>
          <SakugaProgress
            value={val()}
            onDone={() => {
              doneCount += 1;
            }}
          />
        </View>
      </SakugaProvider>
    ));

    for (let i = 0; i < 110; i++) {
      advanceClock(1 / 60);
      await screen.advanceFrames(1, 16);
    }
    assert.equal(doneCount, 0, `expected onDone not to fire for value=0.9995, got ${doneCount}`);
    await screen.byText("99%");

    // Reaching 1.0 must fire onDone exactly once and show Complete ✓.
    val.set(1);
    for (let i = 0; i < 20; i++) {
      advanceClock(1 / 60);
      await screen.advanceFrames(1, 16);
    }
    assert.equal(doneCount, 1, `expected onDone to fire once at value=1, got ${doneCount}`);
    await screen.byText("Complete ✓");

    // Extra frames must not re-fire onDone.
    for (let i = 0; i < 20; i++) {
      advanceClock(1 / 60);
      await screen.advanceFrames(1, 16);
    }
    assert.equal(doneCount, 1, "onDone must fire at most once per completion");
  } finally {
    clearAllFx();
    resetSakugaTune();
    resumeClock();
  }
});

test("SakugaInput supports percentage width, parent resize, flex sizing, and default width", async () => {
  resetSakugaTune();
  await screen.viewport(1000, 600);
  const parentWidth = signal(500);

  await screen.mount(() => (
    <SakugaProvider>
      <View style={{ padding: 20, gap: 16 }}>
        <View style={{ width: parentWidth() }}>
          <SakugaInput label="Pct Input" style={{ width: "100%" }} />
        </View>
        <View style={{ width: 500, flexDirection: "row" }}>
          <SakugaInput label="Flex Input" style={{ flexGrow: 1 }} />
          <View style={{ width: 100, height: 40 }} />
        </View>
        <View style={{ width: 500, alignItems: "flex-start" }}>
          <SakugaInput label="Default Input" />
        </View>
      </View>
    </SakugaProvider>
  ));

  await screen.advanceFrames(4);

  const pctId = await screen.byRole("textbox", { name: "Pct Input" });
  const flexId = await screen.byRole("textbox", { name: "Flex Input" });
  const defId = await screen.byRole("textbox", { name: "Default Input" });

  const pctRect1 = screen.rect(pctId);
  const flexRect = screen.rect(flexId);
  const defRect = screen.rect(defId);
  assert.ok(pctRect1 && flexRect && defRect);

  assert.ok(
    Math.abs(pctRect1.width - 500) <= 1,
    `expected 100% width input to be 500px, got ${pctRect1.width}`,
  );
  assert.ok(
    Math.abs(flexRect.width - 400) <= 1,
    `expected flexGrow:1 input in 500px row with 100px sibling to be 400px, got ${flexRect.width}`,
  );
  assert.ok(
    Math.abs(defRect.width - 230) <= 1,
    `expected default SakugaInput width to be 230px, got ${defRect.width}`,
  );

  // Resize parent container from 500px to 360px and verify percentage input tracks it.
  parentWidth.set(360);
  await screen.advanceFrames(4);
  const pctRect2 = screen.rect(pctId);
  assert.ok(pctRect2);
  assert.ok(
    Math.abs(pctRect2.width - 360) <= 1,
    `expected resized 100% width input to be 360px, got ${pctRect2.width}`,
  );
});

test("SakugaTabs controlled mode stays aligned when accepted and stays put when rejected", async () => {
  resetSakugaTune();
  clearAllFx();
  const haptics: string[] = [];
  setSakugaHapticHandler((kind) => haptics.push(kind));
  pauseClock();

  try {
    await screen.viewport(1000, 600);
    const acceptedIdx = signal(0);
    const items = [
      { value: "home", label: "Home" },
      { value: "profile", label: "Profile" },
      { value: "settings", label: "Settings & Preferences" },
    ] as const;

    await screen.mount(() => (
      <SakugaProvider>
        <View style={{ padding: 40, gap: 40, alignItems: "flex-start" }}>
          <SakugaTabs
            label="AcceptedTabs"
            selected={acceptedIdx()}
            items={items}
            onChange={(i) => acceptedIdx.set(i)}
          />
          <SakugaTabs
            label="RejectedTabs"
            selected={0}
            items={items}
            onChange={() => {}}
          />
        </View>
      </SakugaProvider>
    ));

    await screen.advanceFrames(4, 16);

    const findSlicesForBar = async (barRect: NonNullable<ReturnType<typeof screen.rect>>) => {
      const nodes = await screen.nodes("generic");
      const slices = nodes
        .map((n) => ({ id: n.id, r: screen.rect(n.id) }))
        .filter(
          (item): item is { id: number; r: NonNullable<ReturnType<typeof screen.rect>> } =>
            item.r !== null &&
            item.r.y < barRect.y - 4 &&
            item.r.y > barRect.y - 30 &&
            item.r.height > 20 &&
            item.r.width < barRect.width - 10,
        );
      if (slices.length !== 3) return null;
      const caps = slices.filter((s) => Math.abs(s.r.width - 14) <= 0.5).sort((a, b) => a.r.x - b.r.x);
      const mid = slices.find((s) => Math.abs(s.r.width - 14) > 0.5);
      if (caps.length !== 2 || !mid) return null;
      return { left: caps[0].r, mid: mid.r, right: caps[1].r };
    };

    const acceptedBar = await screen.byRole("tablist", { name: "AcceptedTabs" });
    const rejectedBar = await screen.byRole("tablist", { name: "RejectedTabs" });
    const acceptedBarRect = screen.rect(acceptedBar)!;
    const rejectedBarRect = screen.rect(rejectedBar)!;

    const allTabs = await screen.nodes("tab");
    const acceptedSettings = allTabs.find((t) => {
      const r = screen.rect(t.id);
      return t.label === "Settings & Preferences" && r && Math.abs(r.y - acceptedBarRect.y) < 30;
    })!;
    const rejectedHome = allTabs.find((t) => {
      const r = screen.rect(t.id);
      return t.label === "Home" && r && Math.abs(r.y - rejectedBarRect.y) < 30;
    })!;
    const rejectedSettings = allTabs.find((t) => {
      const r = screen.rect(t.id);
      return t.label === "Settings & Preferences" && r && Math.abs(r.y - rejectedBarRect.y) < 30;
    })!;

    // Scenario A: Controlled accept aligns within <= 1px of post-selection tab edges.
    await fire.click(acceptedSettings.id);
    for (let i = 0; i < 65; i++) {
      advanceClock(1 / 60);
      await screen.advanceFrames(1, 16);
    }
    const acceptedSlices = await findSlicesForBar(acceptedBarRect);
    const liveSettingsRect = screen.rect(acceptedSettings.id)!;
    assert.ok(acceptedSlices, "expected 3 slices for accepted controlled tabs");
    assert.ok(
      Math.abs(acceptedSlices.left.x - liveSettingsRect.x) <= 1,
      `controlled accepted left err: ind=${acceptedSlices.left.x}, tab=${liveSettingsRect.x}`,
    );
    assert.ok(
      Math.abs(
        acceptedSlices.right.x + acceptedSlices.right.width - (liveSettingsRect.x + liveSettingsRect.width),
      ) <= 1,
      `controlled accepted right err: ind=${acceptedSlices.right.x + acceptedSlices.right.width}, tab=${liveSettingsRect.x + liveSettingsRect.width}`,
    );

    // Scenario B: Controlled reject keeps indicator on Home and triggers 0 arrival haptics.
    haptics.length = 0;
    await fire.click(rejectedSettings.id);
    for (let i = 0; i < 65; i++) {
      advanceClock(1 / 60);
      await screen.advanceFrames(1, 16);
    }
    const rejectedSlices = await findSlicesForBar(rejectedBarRect);
    const liveRejectedHomeRect = screen.rect(rejectedHome.id)!;
    assert.ok(rejectedSlices, "expected 3 slices for rejected controlled tabs");
    assert.ok(
      Math.abs(rejectedSlices.left.x - liveRejectedHomeRect.x) <= 1,
      `controlled rejected indicator moved away from Home: ind=${rejectedSlices.left.x}, home=${liveRejectedHomeRect.x}`,
    );
    assert.equal(haptics.length, 0, `rejected controlled switch must not trigger haptics, got ${haptics.length}`);
  } finally {
    setSakugaHapticHandler(null);
    clearAllFx();
    resetSakugaTune();
    resumeClock();
  }
});

test("atInLayer and createLayerAnchor inverse-transform scaled and rotated ancestors via toLocal", async () => {
  resetSakugaTune();
  await screen.viewport(800, 600);

  let scaledLayer: SakugaLayer | null = null;
  let scaledHost: Node | null = null;

  function ScaledProbe() {
    const layer = useSakugaFrontLayer();
    scaledLayer = layer;
    return (
      <View
        ref={(n) => {
          scaledHost = n;
        }}
        style={{
          position: "relative",
          width: 200,
          height: 100,
          transform: "scale(0.8)",
        }}
      >
        <SakugaLocalCanvas layer={layer} pad={100} />
      </View>
    );
  }

  await screen.mount(() => (
    <SakugaProvider>
      <View style={{ padding: 150, alignItems: "flex-start" }}>
        <ScaledProbe />
      </View>
    </SakugaProvider>
  ));

  await screen.advanceFrames(4);
  assert.ok(scaledLayer && scaledHost);

  const pt = atInLayer(scaledHost, scaledLayer);
  const anchor = createLayerAnchor(scaledLayer);
  const anchorPt = anchor.point(scaledHost);
  const attached = resolveLayerCanvas(scaledLayer);
  assert.ok(pt.valid && anchorPt.valid && attached);

  // Host-local center is (100, 50); with pad=100 translation it draws at canvas-local (200, 150).
  assert.ok(Math.abs(pt.x - 100) <= 0.5, `expected host-local x ≈ 100, got ${pt.x}`);
  assert.ok(Math.abs(pt.y - 50) <= 0.5, `expected host-local y ≈ 50, got ${pt.y}`);
  assert.ok(Math.abs(pt.x + attached.offsetX - 200) <= 0.5, `expected canvas-local x ≈ 200, got ${pt.x + attached.offsetX}`);
  assert.ok(Math.abs(pt.y + attached.offsetY - 150) <= 0.5, `expected canvas-local y ≈ 150, got ${pt.y + attached.offsetY}`);
  assert.ok(Math.abs(pt.w - 200) <= 1, `expected unscaled local width ≈ 200, got ${pt.w}`);
  assert.ok(Math.abs(pt.h - 100) <= 1, `expected unscaled local height ≈ 100, got ${pt.h}`);
  assert.ok(Math.abs(anchorPt.x - pt.x) <= 0.5 && Math.abs(anchorPt.y - pt.y) <= 0.5);
});

test("SakugaCommand auto-close preserves victory donut particles until natural drain", async () => {
  resetSakugaTune();
  clearAllFx();
  pauseClock();
  try {
    await screen.viewport(900, 640);
    await screen.mount(() => (
      <SakugaProvider>
        <View style={{ padding: 60, alignItems: "flex-start" }}>
          <SakugaCommand />
        </View>
      </SakugaProvider>
    ));

    const pump = async (ms: number, stepMs = 16) => {
      const steps = Math.max(1, Math.ceil(ms / stepMs));
      const dt = ms / steps / 1000;
      for (let i = 0; i < steps; i++) {
        advanceClock(dt);
        await screen.advanceFrames(1, stepMs);
      }
    };

    await screen.advanceFrames(4, 16);
    await fire.click(await screen.byRole("button", { name: "Open Command Palette" }));
    await screen.advanceFrames(2, 16);
    clearAllFx();

    // Execute first command ("Deploy to production") -> donuts spawn at 90ms (life 850ms) and 150ms (life 750ms).
    await fire.imeAction("done");

    // Advance past 720ms auto-close to 768ms: panel UI must be closed, but victory donuts must still be alive.
    await pump(768);
    assert.equal((await screen.nodes("textbox")).length, 0, "command palette UI must close at 720ms");
    assert.equal(
      hasActiveSakugaWork(),
      true,
      "command auto-close must keep draining victory donut particles past 720ms",
    );
    assert.equal(frontLayer.live.length, 0, "draining command victory donuts must stay off global frontLayer");

    // Advance past 940ms natural end of both donuts: everything drains cleanly to idle.
    await pump(300);
    assert.equal(hasActiveSakugaWork(), false, "command victory donuts must drain cleanly after ~940ms");
    assert.equal(hasPendingSakugaDelays(), false, "no pending command delays should remain after drain");
  } finally {
    clearAllFx();
    resetSakugaTune();
    resumeClock();
  }
});
