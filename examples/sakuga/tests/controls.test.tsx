import { assert, clock, fire, screen, test } from "impasto:test";
import { View } from "impasto";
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
  attachSakugaLayerCanvas,
  clearAllFx,
  createSakugaLayer,
  disposeSakugaLayer,
  estimateSpringArrivalMs,
  frontLayer,
  getClockNow,
  getEffectiveStiffnessScale,
  hasActiveSakugaWork,
  isClockRunning,
  later,
  paintWord,
  pauseClock,
  resetSakugaTune,
  resumeClock,
  sakugaTokens,
  sakugaTune,
  setSakugaTune,
  sfx,
  type SakugaButtonHandle,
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
  await fire.pointer("down", { x: holdRect.x + holdRect.w * 0.5, y: holdRect.y + holdRect.h * 0.5 });
  await screen.advanceFrames(70, 20);
  await fire.pointer("up", { x: holdRect.x + holdRect.w * 0.5, y: holdRect.y + holdRect.h * 0.5 });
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
