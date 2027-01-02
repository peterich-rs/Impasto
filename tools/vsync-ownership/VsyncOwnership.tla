---- MODULE VsyncOwnership ----
EXTENDS Naturals, FiniteSets

\* Bounds for finite-state TLC verification.
\* MaxUiTok bounds UI frame tokens (1..MaxUiTok); MaxRasterTok bounds Raster
\* compositor tokens (101..100+MaxRasterTok); MaxAttachGen bounds cross-generation
\* DetachScript / AttachScript transitions (1..MaxAttachGen).
CONSTANTS MaxUiTok, MaxRasterTok, MaxAttachGen

NONE == 0
UiToks == 1..MaxUiTok
RasterToks == 101..(100 + MaxRasterTok)
AllToks == {NONE} \cup UiToks \cup RasterToks

VARIABLES
    \* Platform Vsync trait & WindowDisplayClock state (crates/embedder/src/display_clock.rs,
    \* crates/embedder/src/{android,macos,ios,ohos}/vsync.rs).
    vsyncPending,      \* ClockState::pending / WindowState::pending / DisplayLinkState::pending
    vsyncInFlight,     \* Token popped by on_vsync/tick/frame before SurfaceVsync sink routes (surface_core.rs)

    \* FrameScheduler (crates/engine/src/host/scheduler.rs)
    schedNext,         \* FrameScheduler::next
    schedArmed,        \* FrameScheduler::armed
    schedInFlight,     \* FrameScheduler::in_flight
    schedPending,      \* FrameScheduler::pending

    \* SurfaceCore state (crates/engine/src/host/multi_window/surface_core.rs)
    uiCompGen,         \* SurfaceStateInner::compositor_generation
    uiFramesInFlight,  \* SurfaceStateInner::in_flight_present (0..1)
    uiPaused,          \* SurfaceStateInner::is_paused()
    uiSurfaceOpen,     \* SurfaceStateInner::surface_open

    \* SurfaceCompositorState (crates/engine/src/host/multi_window/compositor.rs)
    compExpected,      \* SurfaceCompositorState::expected
    compNext,          \* SurfaceCompositorState::next
    compActiveGen,     \* SurfaceCompositorState::active.generation
    prefetch,          \* ListWindow and its requested UI turn
    motionDeadline,    \* "idle" or "armed": occluded finite motion deadline timer

    \* SharedRasterEngine thread state (crates/engine/src/host/multi_window/shared_raster.rs)
    rasterPc,          \* "idle" or "rendering" inside SharedRasterState::run_compositor_frame
    rasterTok,         \* Token argument to SharedRasterState::run_compositor_frame
    rasterGen,         \* Snapshot of run.generation read in SurfaceCompositorState::begin_frame
    rasterSurfaceOpen, \* SurfaceRasterSlot::surfaces.is_open() (shared_raster.rs)

    \* Cross-thread queues (SurfaceCore <-> ScriptCore <-> SharedRasterEngine)
    inboxFrames,       \* SUBSET UiToks: UI vsync ticks routed to SurfaceCore::on_vsync_tick
    inboxCommits,      \* SUBSET RasterToks: CompositorFrameOutcome::Handoff callbacks to SurfaceCore
    inboxWakes,        \* BOOLEAN: coalesced wake / deadline requests
    inboxInterrupt,    \* BOOLEAN: coalesced interrupting PlatformCommand (Pointer/Input/Invalidate)
    inboxCompletions,  \* 0..1: on_present_complete callbacks from SharedRasterEngine
    inboxRetire,       \* BOOLEAN: on_native_surface_retired callback from SharedRasterEngine
    inboxOpen,         \* BOOLEAN: on_native_surface_open_result(Opened) callback from SharedRasterEngine
    rasterUiFrames,    \* 0..1: submit_and_present closures queued on SharedRasterEngine
    rasterCompQueue,   \* SUBSET RasterToks: run_compositor_frame closures queued on SharedRasterEngine
    bootState,         \* Surface registration, queued native_surface_ready, and DropWait fast-ack
    hostClock,         \* Async host vsync dispatch channel with monotonic order tags & surface/clock preservation
    scriptAttach       \* Cross-generation ImpastoSurface <-> ImpastoScriptContext attachment state

coreVars == <<
    vsyncPending, vsyncInFlight,
    schedNext, schedArmed, schedInFlight, schedPending,
    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
    compExpected, compNext, compActiveGen,
    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
    inboxCompletions, inboxRetire, inboxOpen,
    rasterUiFrames, rasterCompQueue
>>

vars == << coreVars, prefetch, motionDeadline, bootState, hostClock, scriptAttach >>

TypeOK ==
    /\ vsyncPending \in AllToks
    /\ vsyncInFlight \in AllToks
    /\ schedNext \in 0..MaxUiTok
    /\ schedArmed \in ({NONE} \cup UiToks)
    /\ schedInFlight \in BOOLEAN
    /\ schedPending \in BOOLEAN
    /\ uiCompGen \in ({NONE} \cup RasterToks)
    /\ uiFramesInFlight \in 0..1
    /\ uiPaused \in BOOLEAN
    /\ uiSurfaceOpen \in BOOLEAN
    /\ compExpected \in ({NONE} \cup RasterToks)
    /\ compNext \in 0..MaxRasterTok
    /\ compActiveGen \in ({NONE} \cup RasterToks)
    /\ prefetch \in [window: {"idle", "preparing", "ready"}, pending: BOOLEAN,
                      lastToken: ({NONE} \cup RasterToks)]
    /\ motionDeadline \in {"idle", "armed"}
    /\ rasterPc \in {"idle", "rendering"}
    /\ rasterTok \in ({NONE} \cup RasterToks)
    /\ rasterGen \in ({NONE} \cup RasterToks)
    /\ rasterSurfaceOpen \in BOOLEAN
    /\ inboxFrames \subseteq UiToks
    /\ inboxCommits \subseteq RasterToks
    /\ inboxWakes \in BOOLEAN
    /\ inboxInterrupt \in BOOLEAN
    /\ inboxCompletions \in 0..1
    /\ inboxRetire \in BOOLEAN
    /\ inboxOpen \in BOOLEAN
    /\ rasterUiFrames \in 0..1
    /\ rasterCompQueue \subseteq RasterToks
    /\ bootState \in [bound: BOOLEAN, queuedReady: BOOLEAN, pendingAck: BOOLEAN]
    /\ hostClock \in [surfaceReady: BOOLEAN,
                      hostTok: AllToks,
                      primedByTouch: BOOLEAN,
                      asyncTok: AllToks,
                      asyncIsCancel: BOOLEAN,
                      asyncFresh: BOOLEAN]
    /\ scriptAttach \in [attached: BOOLEAN, gen: 1..MaxAttachGen, staleTick: BOOLEAN]

EmptyPrefetch == [window |-> "idle", pending |-> FALSE, lastToken |-> NONE]
InitialBoot == [bound |-> FALSE, queuedReady |-> FALSE, pendingAck |-> FALSE]
InitialHostClock == [surfaceReady |-> TRUE,
                     hostTok |-> NONE,
                     primedByTouch |-> FALSE,
                     asyncTok |-> NONE,
                     asyncIsCancel |-> FALSE,
                     asyncFresh |-> FALSE]
InitialScriptAttach == [attached |-> TRUE, gen |-> 1, staleTick |-> FALSE]

Init ==
    /\ vsyncPending = NONE
    /\ vsyncInFlight = NONE
    /\ schedNext = 0
    /\ schedArmed = NONE
    /\ schedInFlight = FALSE
    /\ schedPending = FALSE
    /\ uiCompGen = NONE
    /\ uiFramesInFlight = 0
    /\ uiPaused = FALSE
    /\ uiSurfaceOpen = FALSE
    /\ compExpected = NONE
    /\ compNext = 0
    /\ compActiveGen = NONE
    /\ prefetch = EmptyPrefetch
    /\ motionDeadline = "idle"
    /\ rasterPc = "idle"
    /\ rasterTok = NONE
    /\ rasterGen = NONE
    /\ rasterSurfaceOpen = FALSE
    /\ inboxFrames = {}
    /\ inboxCommits = {}
    /\ inboxWakes = FALSE
    /\ inboxInterrupt = FALSE
    /\ inboxCompletions = 0
    /\ inboxRetire = FALSE
    /\ inboxOpen = FALSE
    /\ rasterUiFrames = 0
    /\ rasterCompQueue = {}
    /\ bootState = InitialBoot
    /\ hostClock = InitialHostClock
    /\ scriptAttach = InitialScriptAttach

\* ---------------------------------------------------------------------------
\* Helper predicates for the two-step UI actions (on_command -> stop -> arm)
\* ---------------------------------------------------------------------------

\* Whether no competing UI commands/callbacks are pending when activating
\* SurfaceCompositorState in SurfaceCore::on_present_complete (surface_core.rs).
InboxEmpty(frames, commits, wakes, interrupt, comps, retire, open) ==
    /\ frames = {}
    /\ commits = {}
    /\ ~wakes
    /\ ~interrupt
    /\ comps = 0
    /\ ~retire
    /\ ~open

\* Can ArmUi run without exceeding MaxUiTok?
CanArmUi(curUiCompGen, curArmed, curInFlight) ==
    (curUiCompGen = NONE /\ curArmed = NONE /\ ~curInFlight) => schedNext < MaxUiTok

\* Effect of surface_core.rs::arm_vsync given post-stop uiCompGen and current scheduler/vsync state.
ArmUiStep(curUiCompGen, curArmed, curInFlight, curPending, curVsync) ==
    IF curUiCompGen = NONE THEN
        IF curArmed = NONE /\ ~curInFlight THEN
            [ next |-> schedNext + 1,
              armed |-> schedNext + 1,
              pending |-> FALSE,
              vsync |-> schedNext + 1 ]
        ELSE
            [ next |-> schedNext,
              armed |-> curArmed,
              pending |-> TRUE,
              vsync |-> curVsync ]
    ELSE
        [ next |-> schedNext,
          armed |-> curArmed,
          pending |-> curPending,
          vsync |-> curVsync ]

\* Effect of surface_core.rs frame completion + scheduler.rs::finish(again)
\* when schedInFlight is TRUE right after scheduler.accept(t).
EndFrameFromInFlight(curArmed, curPending, curVsync, again) ==
    IF curArmed /= NONE THEN
        IF ~again /\ ~curPending THEN
            [ next |-> schedNext,
              armed |-> NONE,
              inFlight |-> FALSE,
              pending |-> FALSE,
              vsync |-> IF curVsync = curArmed THEN NONE ELSE curVsync ]
        ELSE
            [ next |-> schedNext,
              armed |-> curArmed,
              inFlight |-> FALSE,
              pending |-> FALSE,
              vsync |-> curVsync ]
    ELSE IF again \/ curPending THEN
        [ next |-> schedNext + 1,
          armed |-> schedNext + 1,
          inFlight |-> FALSE,
          pending |-> FALSE,
          vsync |-> schedNext + 1 ]
    ELSE
        [ next |-> schedNext,
          armed |-> NONE,
          inFlight |-> FALSE,
          pending |-> FALSE,
          vsync |-> curVsync ]

\* Whether EndFrameFromInFlight would allocate a new token.
CanEndFrameFromInFlight(curArmed, curPending, again) ==
    (curArmed = NONE /\ (again \/ curPending)) => schedNext < MaxUiTok

\* Effect of SurfaceCore::stop_compositor (surface_core.rs)
\* plus SurfaceCompositorState::cancel_and_take under callback_gate (compositor.rs).
StopCompositorStep(curVsync) ==
    IF uiCompGen = NONE THEN
        [ uiGen |-> NONE,
          expected |-> compExpected,
          activeGen |-> compActiveGen,
          vsync |-> curVsync ]
    ELSE
        [ uiGen |-> NONE,
          expected |-> NONE,
          activeGen |-> NONE,
          vsync |-> IF compExpected /= NONE /\ curVsync = compExpected THEN NONE ELSE curVsync ]

\* Effect of SurfaceCore::cancel_all_scheduling (surface_core.rs) + FrameScheduler::cancel (scheduler.rs).
CancelUiVsyncStep(curVsync) ==
    IF schedArmed /= NONE THEN
        [ armed |-> NONE,
          pending |-> FALSE,
          vsync |-> IF curVsync = schedArmed THEN NONE ELSE curVsync ]
    ELSE
        [ armed |-> NONE,
          pending |-> FALSE,
          vsync |-> curVsync ]

\* ---------------------------------------------------------------------------
\* 1-3. Platform Vsync callback pop & SurfaceVsync routing (display_clock.rs, {android,macos,ios,ohos}/vsync.rs, surface_core.rs)
\* ---------------------------------------------------------------------------

\* Platform display-link/Choreographer pops pending token before invoking sink(token) outside lock.
PlatformTickPop ==
    /\ vsyncPending /= NONE
    /\ vsyncInFlight = NONE
    /\ vsyncInFlight' = vsyncPending
    /\ vsyncPending' = NONE
    /\ UNCHANGED << schedNext, schedArmed, schedInFlight, schedPending,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compExpected, compNext, compActiveGen,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

\* sink(token) routes UI token to SurfaceCore::on_vsync_tick (surface_core.rs).
PlatformRouteUiToken ==
    /\ vsyncInFlight \in UiToks
    /\ inboxFrames' = inboxFrames \cup {vsyncInFlight}
    /\ vsyncInFlight' = NONE
    /\ UNCHANGED << vsyncPending,
                    schedNext, schedArmed, schedInFlight, schedPending,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compExpected, compNext, compActiveGen,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

\* sink(token) routes Raster token through SurfaceCore::on_compositor_vsync_tick -> SharedRasterEngine::run_compositor_frame.
PlatformRouteRasterToken ==
    /\ vsyncInFlight \in RasterToks
    /\ rasterCompQueue' = IF compExpected = vsyncInFlight
                          THEN rasterCompQueue \cup {vsyncInFlight}
                          ELSE rasterCompQueue
    /\ vsyncInFlight' = NONE
    /\ UNCHANGED << vsyncPending,
                    schedNext, schedArmed, schedInFlight, schedPending,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compExpected, compNext, compActiveGen,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames >>

\* ---------------------------------------------------------------------------
\* 4. External / platform command producers (surface_core.rs / script_core.rs)
\* ---------------------------------------------------------------------------

PostInterrupt ==
    /\ ~inboxInterrupt
    /\ inboxInterrupt' = TRUE
    /\ UNCHANGED << vsyncPending, vsyncInFlight,
                    schedNext, schedArmed, schedInFlight, schedPending,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compExpected, compNext, compActiveGen,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

PostWake ==
    /\ ~inboxWakes
    /\ inboxWakes' = TRUE
    /\ UNCHANGED << vsyncPending, vsyncInFlight,
                    schedNext, schedArmed, schedInFlight, schedPending,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compExpected, compNext, compActiveGen,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

\* ---------------------------------------------------------------------------
\* 5. UiHandleFrame: UI Vsync tick (surface_core.rs::on_vsync_tick -> script_core.rs::tick_frame)
\* ---------------------------------------------------------------------------

UiHandleFrame ==
    \E t \in inboxFrames :
        /\ inboxFrames' = inboxFrames \ {t}
        /\ IF schedInFlight \/ schedArmed /= t THEN
               \* Stale token ignored (surface_core.rs::on_vsync_tick)
               UNCHANGED << vsyncPending, vsyncInFlight,
                            schedNext, schedArmed, schedInFlight, schedPending,
                            uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                            compExpected, compNext, compActiveGen,
                            rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                            inboxCommits, inboxWakes, inboxInterrupt,
                            inboxCompletions, inboxRetire, inboxOpen,
                            rasterUiFrames, rasterCompQueue >>
           ELSE
               \* Accept t (schedArmed := NONE, schedInFlight := TRUE), then run on_frame -> end_frame
               \/ /\ uiPaused
                  /\ schedNext' = schedNext
                  /\ schedArmed' = NONE
                  /\ schedInFlight' = FALSE
                  /\ schedPending' = FALSE
                  /\ vsyncPending' = vsyncPending
                  /\ UNCHANGED << uiFramesInFlight, rasterUiFrames >>
               \/ /\ ~uiPaused
                  /\ (~uiSurfaceOpen \/ uiFramesInFlight >= 1)
                  /\ CanEndFrameFromInFlight(NONE, schedPending, FALSE)
                  /\ LET ef == EndFrameFromInFlight(NONE, schedPending, vsyncPending, FALSE) IN
                     /\ schedNext' = ef.next
                     /\ schedArmed' = ef.armed
                     /\ schedInFlight' = ef.inFlight
                     /\ schedPending' = ef.pending
                     /\ vsyncPending' = ef.vsync
                  /\ UNCHANGED << uiFramesInFlight, rasterUiFrames >>
               \/ /\ ~uiPaused
                  /\ uiSurfaceOpen
                  /\ uiFramesInFlight < 1
                  \* Either unchanged/not admitted (end_frame(FALSE)), or submitted to Raster
                  /\ \E submitted \in BOOLEAN, wantAgain \in BOOLEAN :
                        /\ (~submitted => ~wantAgain)
                        /\ LET newInFlight == IF submitted THEN uiFramesInFlight + 1 ELSE uiFramesInFlight
                               efAgain == FALSE
                           IN
                           /\ CanEndFrameFromInFlight(NONE, schedPending, efAgain)
                           /\ LET ef == EndFrameFromInFlight(NONE, schedPending, vsyncPending, efAgain) IN
                              /\ schedNext' = ef.next
                              /\ schedArmed' = ef.armed
                              /\ schedInFlight' = ef.inFlight
                              /\ schedPending' = ef.pending
                              /\ vsyncPending' = ef.vsync
                           /\ uiFramesInFlight' = newInFlight
                           /\ rasterUiFrames' = IF submitted THEN rasterUiFrames + 1 ELSE rasterUiFrames
               /\ UNCHANGED << vsyncInFlight,
                               uiCompGen, uiPaused, uiSurfaceOpen,
                               compExpected, compNext, compActiveGen,
                               rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                               inboxCommits, inboxWakes, inboxInterrupt,
                               inboxCompletions, inboxRetire, inboxOpen,
                               rasterCompQueue >>

\* ---------------------------------------------------------------------------
\* 6. UiHandleWake: Deadline / wake tick (script_core.rs::on_wake_timer -> surface_core.rs)
\* ---------------------------------------------------------------------------

UiHandleWake ==
    /\ inboxWakes
    /\ inboxWakes' = FALSE
    /\ LET st == StopCompositorStep(vsyncPending) IN
       /\ uiCompGen' = st.uiGen
       /\ compExpected' = st.expected
       /\ compActiveGen' = st.activeGen
       /\ IF uiPaused THEN
              /\ vsyncPending' = st.vsync
              /\ UNCHANGED << schedNext, schedArmed, schedInFlight, schedPending,
                              uiFramesInFlight, rasterUiFrames >>
          ELSE IF schedInFlight THEN
              /\ schedPending' = TRUE
              /\ vsyncPending' = st.vsync
              /\ UNCHANGED << schedNext, schedArmed, schedInFlight,
                              uiFramesInFlight, rasterUiFrames >>
          ELSE IF schedArmed /= NONE THEN
              \* Wake must not steal an already armed platform token (scheduler.rs / surface_core.rs)
              /\ vsyncPending' = st.vsync
              /\ UNCHANGED << schedNext, schedArmed, schedInFlight, schedPending,
                              uiFramesInFlight, rasterUiFrames >>
          ELSE
              \* Allocate & accept local token without posting to vsyncPending (scheduler.rs)
              /\ schedNext < MaxUiTok
              /\ LET nextAfterAccept == schedNext + 1 IN
                 \E submitted \in BOOLEAN, wantAgain \in BOOLEAN :
                    /\ (~submitted => ~wantAgain)
                    /\ (submitted => (~uiPaused /\ uiSurfaceOpen /\ uiFramesInFlight < 1))
                    /\ LET newInFlight == IF submitted THEN uiFramesInFlight + 1 ELSE uiFramesInFlight
                           efAgain == FALSE
                           needArm == efAgain \/ FALSE
                       IN
                       /\ (needArm => nextAfterAccept < MaxUiTok)
                       /\ IF needArm THEN
                              /\ schedNext' = nextAfterAccept + 1
                              /\ schedArmed' = nextAfterAccept + 1
                              /\ schedInFlight' = FALSE
                              /\ schedPending' = FALSE
                              /\ vsyncPending' = nextAfterAccept + 1
                          ELSE
                              /\ schedNext' = nextAfterAccept
                              /\ schedArmed' = NONE
                              /\ schedInFlight' = FALSE
                              /\ schedPending' = FALSE
                              /\ vsyncPending' = st.vsync
                       /\ uiFramesInFlight' = newInFlight
                       /\ rasterUiFrames' = IF submitted THEN rasterUiFrames + 1 ELSE rasterUiFrames
    /\ UNCHANGED << vsyncInFlight, uiPaused, uiSurfaceOpen,
                    compNext,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterCompQueue >>

\* ---------------------------------------------------------------------------
\* 7. UiHandleInterrupt: Pointer/Input/Invalidate (script_core.rs::deliver_command_batch -> surface_core.rs)
\* ---------------------------------------------------------------------------

UiHandleInterrupt ==
    /\ inboxInterrupt
    /\ inboxInterrupt' = FALSE
    /\ LET st == StopCompositorStep(vsyncPending) IN
       /\ uiCompGen' = st.uiGen
       /\ compExpected' = st.expected
       /\ compActiveGen' = st.activeGen
       /\ IF ~uiPaused THEN
              /\ CanArmUi(st.uiGen, schedArmed, schedInFlight)
              /\ LET armRes == ArmUiStep(st.uiGen, schedArmed, schedInFlight, schedPending, st.vsync) IN
                 /\ schedNext' = armRes.next
                 /\ schedArmed' = armRes.armed
                 /\ schedPending' = armRes.pending
                 /\ vsyncPending' = armRes.vsync
          ELSE
              /\ vsyncPending' = st.vsync
              /\ UNCHANGED << schedNext, schedArmed, schedPending >>
    /\ UNCHANGED << vsyncInFlight, schedInFlight,
                    uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compNext,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

\* ---------------------------------------------------------------------------
\* 8-9. Lifecycle Pause / Resume (surface_core.rs::set_lifecycle / script_core.rs)
\* ---------------------------------------------------------------------------

UiLifecyclePause ==
    /\ ~uiPaused
    /\ LET st == StopCompositorStep(vsyncPending) IN
       /\ uiCompGen' = st.uiGen
       /\ compExpected' = st.expected
       /\ compActiveGen' = st.activeGen
       /\ vsyncPending' = st.vsync
       /\ uiPaused' = TRUE
    /\ UNCHANGED << vsyncInFlight,
                    schedNext, schedArmed, schedInFlight, schedPending,
                    uiFramesInFlight, uiSurfaceOpen,
                    compNext,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

UiLifecycleResume ==
    /\ uiPaused
    /\ LET st == StopCompositorStep(vsyncPending)
           cv == CancelUiVsyncStep(st.vsync)
       IN
       /\ uiCompGen' = st.uiGen
       /\ compExpected' = st.expected
       /\ compActiveGen' = st.activeGen
       /\ CanArmUi(st.uiGen, cv.armed, schedInFlight)
       /\ LET armRes == ArmUiStep(st.uiGen, cv.armed, schedInFlight, cv.pending, cv.vsync) IN
          /\ schedNext' = armRes.next
          /\ schedArmed' = armRes.armed
          /\ schedPending' = armRes.pending
          /\ vsyncPending' = armRes.vsync
       /\ uiPaused' = FALSE
    /\ UNCHANGED << vsyncInFlight, schedInFlight,
                    uiFramesInFlight, uiSurfaceOpen,
                    compNext,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

\* ---------------------------------------------------------------------------
\* 10-11. Surface Retire & Open (surface_core.rs / shared_raster.rs)
\* ---------------------------------------------------------------------------

RasterRetireSurface ==
    /\ rasterSurfaceOpen
    /\ rasterSurfaceOpen' = FALSE
    /\ inboxRetire' = TRUE
    /\ inboxOpen' = FALSE \* models SurfaceCore generation gating rejecting stale open
    /\ UNCHANGED << vsyncPending, vsyncInFlight,
                    schedNext, schedArmed, schedInFlight, schedPending,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compExpected, compNext, compActiveGen,
                    rasterPc, rasterTok, rasterGen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions,
                    rasterUiFrames, rasterCompQueue >>

UiDidRetireSurface ==
    /\ inboxRetire
    /\ inboxRetire' = FALSE
    /\ IF uiSurfaceOpen THEN
           LET st == StopCompositorStep(vsyncPending)
               cv == CancelUiVsyncStep(st.vsync)
           IN
           /\ uiSurfaceOpen' = FALSE
           /\ uiCompGen' = st.uiGen
           /\ compExpected' = st.expected
           /\ compActiveGen' = st.activeGen
           /\ schedArmed' = cv.armed
           /\ schedPending' = cv.pending
           /\ vsyncPending' = cv.vsync
       ELSE
           UNCHANGED << uiSurfaceOpen, uiCompGen, compExpected, compActiveGen,
                        schedArmed, schedPending, vsyncPending >>
    /\ UNCHANGED << vsyncInFlight, schedNext, schedInFlight,
                    uiFramesInFlight, uiPaused,
                    compNext,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

RasterOpenSurface ==
    /\ ~rasterSurfaceOpen
    /\ ~inboxOpen
    \* Retire completion is applied before a subsequent native_surface_ready open (surface_core.rs / shared_raster.rs).
    /\ ~inboxRetire
    \* SurfaceReady arrived through on_command (stop compositor) before posting open to Raster.
    /\ LET st == StopCompositorStep(vsyncPending) IN
       /\ uiCompGen' = st.uiGen
       /\ compExpected' = st.expected
       /\ compActiveGen' = st.activeGen
       /\ vsyncPending' = st.vsync
       /\ rasterSurfaceOpen' = TRUE
       /\ inboxOpen' = TRUE
    /\ UNCHANGED << vsyncInFlight,
                    schedNext, schedArmed, schedInFlight, schedPending,
                    uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compNext,
                    rasterPc, rasterTok, rasterGen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire,
                    rasterUiFrames, rasterCompQueue >>

UiApplySurfaceOpened ==
    /\ inboxOpen
    /\ inboxOpen' = FALSE
    /\ IF ~uiPaused THEN
           /\ CanArmUi(uiCompGen, schedArmed, schedInFlight)
           /\ LET armRes == ArmUiStep(uiCompGen, schedArmed, schedInFlight, schedPending, vsyncPending) IN
              /\ schedNext' = armRes.next
              /\ schedArmed' = armRes.armed
              /\ schedPending' = armRes.pending
              /\ vsyncPending' = armRes.vsync
       ELSE
           UNCHANGED << schedNext, schedArmed, schedPending, vsyncPending >>
    /\ uiSurfaceOpen' = TRUE
    /\ UNCHANGED << vsyncInFlight, schedInFlight,
                    uiCompGen, uiFramesInFlight, uiPaused,
                    compExpected, compNext, compActiveGen,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire,
                    rasterUiFrames, rasterCompQueue >>

\* ---------------------------------------------------------------------------
\* 12-13. SharedRasterEngine UI Frame & SurfaceCore::on_present_complete (shared_raster.rs, surface_core.rs, compositor.rs)
\* ---------------------------------------------------------------------------

RasterRunUiFrame ==
    /\ rasterUiFrames > 0
    /\ inboxCompletions < 1
    /\ rasterUiFrames' = rasterUiFrames - 1
    /\ inboxCompletions' = inboxCompletions + 1
    /\ UNCHANGED << vsyncPending, vsyncInFlight,
                    schedNext, schedArmed, schedInFlight, schedPending,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compExpected, compNext, compActiveGen,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxRetire, inboxOpen,
                    rasterCompQueue >>

UiFinishRasterFrameActivate ==
    /\ inboxCompletions > 0
    /\ uiFramesInFlight > 0
    /\ LET newInFlight == uiFramesInFlight - 1
           newComps == inboxCompletions - 1
       IN
       /\ uiCompGen = NONE
       /\ ~schedInFlight
       /\ newInFlight = 0
       /\ ~uiPaused
       /\ uiSurfaceOpen
       /\ InboxEmpty(inboxFrames, inboxCommits, inboxWakes, inboxInterrupt, newComps, inboxRetire, inboxOpen)
       /\ compNext < MaxRasterTok
       /\ LET cv == CancelUiVsyncStep(vsyncPending)
              tok == 100 + compNext + 1
          IN
          /\ schedArmed' = cv.armed
          /\ schedPending' = cv.pending
          /\ uiFramesInFlight' = newInFlight
          /\ inboxCompletions' = newComps
          /\ compNext' = compNext + 1
          /\ compExpected' = tok
          /\ compActiveGen' = tok
          /\ uiCompGen' = tok
          /\ vsyncPending' = tok
    /\ UNCHANGED << vsyncInFlight, schedNext, schedInFlight,
                    uiPaused, uiSurfaceOpen,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

UiFinishRasterFrameNormal ==
    /\ inboxCompletions > 0
    /\ uiFramesInFlight > 0
    /\ uiFramesInFlight' = uiFramesInFlight - 1
    /\ inboxCompletions' = inboxCompletions - 1
    /\ \E again \in BOOLEAN :
          IF again /\ ~uiPaused THEN
              /\ CanArmUi(uiCompGen, schedArmed, schedInFlight)
              /\ LET armRes == ArmUiStep(uiCompGen, schedArmed, schedInFlight, schedPending, vsyncPending) IN
                 /\ schedNext' = armRes.next
                 /\ schedArmed' = armRes.armed
                 /\ schedPending' = armRes.pending
                 /\ vsyncPending' = armRes.vsync
          ELSE
              UNCHANGED << schedNext, schedArmed, schedPending, vsyncPending >>
    /\ UNCHANGED << vsyncInFlight, schedInFlight,
                    uiCompGen, uiPaused, uiSurfaceOpen,
                    compExpected, compNext, compActiveGen,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

\* ---------------------------------------------------------------------------
\* 14-16. SharedRasterState Compositor Frame, Continue, Handoff (shared_raster.rs, compositor.rs)
\* ---------------------------------------------------------------------------

RasterStartCompositorFrame ==
    /\ rasterPc = "idle"
    /\ \E t \in rasterCompQueue :
        /\ rasterCompQueue' = rasterCompQueue \ {t}
        /\ IF compExpected = t /\ compActiveGen /= NONE THEN
               /\ rasterPc' = "rendering"
               /\ rasterTok' = t
               /\ rasterGen' = compActiveGen
           ELSE
               /\ rasterPc' = "idle"
               /\ rasterTok' = NONE
               /\ rasterGen' = NONE
    /\ UNCHANGED << vsyncPending, vsyncInFlight,
                    schedNext, schedArmed, schedInFlight, schedPending,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compExpected, compNext, compActiveGen,
                    rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames >>

RasterCompositorContinue ==
    /\ rasterPc = "rendering"
    /\ rasterSurfaceOpen
    /\ (compExpected = rasterTok => compNext < MaxRasterTok)
    /\ IF compExpected = rasterTok THEN
           LET nextTok == 100 + compNext + 1 IN
           /\ compNext' = compNext + 1
           /\ compExpected' = nextTok
           /\ vsyncPending' = nextTok
       ELSE
           UNCHANGED << compNext, compExpected, vsyncPending >>
    /\ rasterPc' = "idle"
    /\ rasterTok' = NONE
    /\ rasterGen' = NONE
    /\ UNCHANGED << vsyncInFlight,
                    schedNext, schedArmed, schedInFlight, schedPending,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compActiveGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

RasterCompositorHandoff ==
    /\ rasterPc = "rendering"
    /\ IF compExpected = rasterTok THEN
           /\ compExpected' = NONE
           /\ inboxCommits' = inboxCommits \cup {rasterGen}
       ELSE
           UNCHANGED << compExpected, inboxCommits >>
    /\ rasterPc' = "idle"
    /\ rasterTok' = NONE
    /\ rasterGen' = NONE
    /\ UNCHANGED << vsyncPending, vsyncInFlight,
                    schedNext, schedArmed, schedInFlight, schedPending,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compNext, compActiveGen, rasterSurfaceOpen,
                    inboxFrames, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

\* ---------------------------------------------------------------------------
\* 17. SurfaceCore::on_compositor_frame_outcome(Handoff) (surface_core.rs)
\* ---------------------------------------------------------------------------

UiHandleCommitCompositorState ==
    \E g \in inboxCommits :
        /\ inboxCommits' = inboxCommits \ {g}
        /\ IF uiCompGen /= g THEN
               UNCHANGED << vsyncPending, vsyncInFlight,
                            schedNext, schedArmed, schedInFlight, schedPending,
                            uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                            compExpected, compNext, compActiveGen,
                            rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                            inboxFrames, inboxWakes, inboxInterrupt,
                            inboxCompletions, inboxRetire, inboxOpen,
                            rasterUiFrames, rasterCompQueue >>
           ELSE
               LET st == StopCompositorStep(vsyncPending) IN
               /\ uiCompGen' = st.uiGen
               /\ compExpected' = st.expected
               /\ compActiveGen' = st.activeGen
               /\ IF uiPaused THEN
                      /\ vsyncPending' = st.vsync
                      /\ UNCHANGED << schedNext, schedArmed, schedInFlight, schedPending,
                                      uiFramesInFlight, rasterUiFrames >>
                  ELSE
                      \* Either handoff(time=None) or request() returned None -> arm(runtime)
                      \/ /\ CanArmUi(st.uiGen, schedArmed, schedInFlight)
                         /\ LET armRes == ArmUiStep(st.uiGen, schedArmed, schedInFlight, schedPending, st.vsync) IN
                            /\ schedNext' = armRes.next
                            /\ schedArmed' = armRes.armed
                            /\ schedPending' = armRes.pending
                            /\ vsyncPending' = armRes.vsync
                         /\ UNCHANGED << schedInFlight, uiFramesInFlight, rasterUiFrames >>
                      \* Or handoff(time=Some) /\ schedArmed = NONE /\ ~schedInFlight -> local frame
                      \/ /\ schedArmed = NONE
                         /\ ~schedInFlight
                         /\ schedNext < MaxUiTok
                         /\ LET nextAfterAccept == schedNext + 1 IN
                            \E submitted \in BOOLEAN, wantAgain \in BOOLEAN :
                               /\ (~submitted => ~wantAgain)
                               /\ (submitted => (~uiPaused /\ uiSurfaceOpen /\ uiFramesInFlight < 1))
                               /\ LET newInFlight == IF submitted THEN uiFramesInFlight + 1 ELSE uiFramesInFlight
                                      efAgain == FALSE
                                  IN
                                  /\ (efAgain => nextAfterAccept < MaxUiTok)
                                  /\ IF efAgain THEN
                                         /\ schedNext' = nextAfterAccept + 1
                                         /\ schedArmed' = nextAfterAccept + 1
                                         /\ schedInFlight' = FALSE
                                         /\ schedPending' = FALSE
                                         /\ vsyncPending' = nextAfterAccept + 1
                                     ELSE
                                         /\ schedNext' = nextAfterAccept
                                         /\ schedArmed' = NONE
                                         /\ schedInFlight' = FALSE
                                         /\ schedPending' = FALSE
                                         /\ vsyncPending' = st.vsync
                                  /\ uiFramesInFlight' = newInFlight
                                  /\ rasterUiFrames' = IF submitted THEN rasterUiFrames + 1 ELSE rasterUiFrames
               /\ UNCHANGED << vsyncInFlight, uiPaused, uiSurfaceOpen,
                               compNext,
                               rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                               inboxFrames, inboxWakes, inboxInterrupt,
                               inboxCompletions, inboxRetire, inboxOpen,
                               rasterCompQueue >>

\* ---------------------------------------------------------------------------
\* 17b. Cross-generation DetachScript / EvictScript, AttachScript & async
\*      multi-window FrameTicket settlement (surface_core.rs, script_core.rs)
\* ---------------------------------------------------------------------------

\* SurfaceCore::on_vsync_tick accepts an armed UI token. When unpaused and the
\* native surface is open, it dispatches an async FrameTicket to ScriptCore::tick_frame
\* leaving schedInFlight = TRUE; if paused or the native surface is closed, it cancels
\* and finishes immediately without launching a script frame or re-arming vsync.
UiAcceptScriptFrame ==
    /\ scriptAttach.attached
    /\ uiCompGen = NONE
    /\ compExpected = NONE
    /\ ~schedInFlight
    /\ \E t \in inboxFrames :
        /\ schedArmed = t
        /\ inboxFrames' = inboxFrames \ {t}
        /\ schedArmed' = NONE
        /\ IF ~uiPaused /\ uiSurfaceOpen THEN
               /\ schedInFlight' = TRUE
               /\ UNCHANGED schedPending
           ELSE
               /\ schedInFlight' = FALSE
               /\ schedPending' = FALSE
        /\ UNCHANGED << vsyncPending, vsyncInFlight,
                        schedNext,
                        uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                        compExpected, compNext, compActiveGen,
                        rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                        inboxCommits, inboxWakes, inboxInterrupt,
                        inboxCompletions, inboxRetire, inboxOpen,
                        rasterUiFrames, rasterCompQueue, scriptAttach >>

\* Live FrameTicket::finish (again = TRUE/FALSE) or FrameTicket::drop (again = FALSE)
\* settles schedInFlight for the active generation and arms any pending follow-up frame
\* ONLY when unpaused and uiSurfaceOpen; otherwise cancels without re-arming.
UiCompleteScriptFrame ==
    /\ scriptAttach.attached
    /\ schedInFlight
    /\ uiCompGen = NONE
    /\ compExpected = NONE
    /\ IF ~uiPaused /\ uiSurfaceOpen THEN
           \E again \in BOOLEAN :
               /\ CanEndFrameFromInFlight(schedArmed, schedPending, again)
               /\ LET ef == EndFrameFromInFlight(schedArmed, schedPending, vsyncPending, again) IN
                  /\ schedNext' = ef.next
                  /\ schedArmed' = ef.armed
                  /\ schedInFlight' = ef.inFlight
                  /\ schedPending' = ef.pending
                  /\ vsyncPending' = ef.vsync
       ELSE
           LET cv == CancelUiVsyncStep(vsyncPending) IN
           /\ schedNext' = schedNext
           /\ schedArmed' = cv.armed
           /\ schedInFlight' = FALSE
           /\ schedPending' = cv.pending
           /\ vsyncPending' = cv.vsync
    /\ UNCHANGED << vsyncInFlight,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compExpected, compNext, compActiveGen,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue, scriptAttach >>

\* SurfaceCore::transition_lifecycle(Hidden | Paused) immediately cancels any armed
\* UI vsync token and revokes any in-flight FrameTicket.
UiSurfacePause ==
    /\ scriptAttach.attached
    /\ ~uiPaused
    /\ LET st == StopCompositorStep(vsyncPending)
           cv == CancelUiVsyncStep(st.vsync)
       IN
       /\ uiCompGen' = st.uiGen
       /\ compExpected' = st.expected
       /\ compActiveGen' = st.activeGen
       /\ schedArmed' = cv.armed
       /\ schedInFlight' = FALSE
       /\ schedPending' = cv.pending
       /\ vsyncPending' = cv.vsync
       /\ uiPaused' = TRUE
    /\ scriptAttach' = [scriptAttach EXCEPT !.staleTick = scriptAttach.staleTick \/ schedInFlight]
    /\ UNCHANGED << vsyncInFlight, schedNext,
                    uiFramesInFlight, uiSurfaceOpen,
                    compNext,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

\* Orphaned old-generation FrameTicket wakes up or drops after detach/reattach.
\* Because SurfaceCore validates (generation, seq), stale settlement is a strict no-op
\* and cannot clobber a newer generation's schedInFlight or schedArmed state.
UiDropStaleScriptTick ==
    /\ scriptAttach.staleTick
    /\ scriptAttach' = [scriptAttach EXCEPT !.staleTick = FALSE]
    /\ UNCHANGED coreVars

\* SurfaceCore::detach_script / evict_script atomically bumps AttachmentGeneration,
\* stops CompositorMode, cancels armed UI vsync, and immediately settles any in-flight
\* old-generation frame so a newly attached script is never blocked on the old lane.
UiDetachScript ==
    /\ scriptAttach.attached
    /\ scriptAttach.gen < MaxAttachGen
    /\ LET st == StopCompositorStep(vsyncPending)
           cv == CancelUiVsyncStep(st.vsync)
       IN
       /\ uiCompGen' = st.uiGen
       /\ compExpected' = st.expected
       /\ compActiveGen' = st.activeGen
       /\ schedArmed' = cv.armed
       /\ schedInFlight' = FALSE
       /\ schedPending' = cv.pending
       /\ vsyncPending' = cv.vsync
    /\ scriptAttach' = [attached |-> FALSE,
                        gen |-> scriptAttach.gen + 1,
                        staleTick |-> scriptAttach.staleTick \/ schedInFlight]
    /\ UNCHANGED << vsyncInFlight, schedNext,
                    uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compNext,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

\* SurfaceCore::attach_script bumps AttachmentGeneration and arms a fresh UI frame
\* ONLY when unpaused and uiSurfaceOpen (preserving SingleVsyncOwner and NoOrphanedUiToken).
UiAttachScript ==
    /\ ~scriptAttach.attached
    /\ scriptAttach.gen < MaxAttachGen
    /\ IF ~uiPaused /\ uiSurfaceOpen THEN
           /\ CanArmUi(uiCompGen, schedArmed, schedInFlight)
           /\ LET armRes == ArmUiStep(uiCompGen, schedArmed, schedInFlight, schedPending, vsyncPending) IN
              /\ schedNext' = armRes.next
              /\ schedArmed' = armRes.armed
              /\ schedPending' = armRes.pending
              /\ vsyncPending' = armRes.vsync
       ELSE
           UNCHANGED << schedNext, schedArmed, schedPending, vsyncPending >>
    /\ scriptAttach' = [attached |-> TRUE,
                        gen |-> scriptAttach.gen + 1,
                        staleTick |-> scriptAttach.staleTick]
    /\ UNCHANGED << vsyncInFlight, schedInFlight,
                    uiCompGen, uiFramesInFlight, uiPaused, uiSurfaceOpen,
                    compExpected, compNext, compActiveGen,
                    rasterPc, rasterTok, rasterGen, rasterSurfaceOpen,
                    inboxFrames, inboxCommits, inboxWakes, inboxInterrupt,
                    inboxCompletions, inboxRetire, inboxOpen,
                    rasterUiFrames, rasterCompQueue >>

\* ---------------------------------------------------------------------------
\* 18. BoundReached: clean quiescence when finite token bounds are exhausted
\* ---------------------------------------------------------------------------

BoundReached ==
    /\ schedNext = MaxUiTok
    /\ compNext = MaxRasterTok
    /\ vsyncPending = NONE
    /\ vsyncInFlight = NONE
    /\ schedArmed = NONE
    /\ ~schedInFlight
    /\ uiCompGen = NONE
    /\ compExpected = NONE
    /\ rasterPc = "idle"
    /\ rasterUiFrames = 0
    /\ rasterCompQueue = {}
    /\ bootState = InitialBoot
    /\ hostClock = InitialHostClock
    /\ InboxEmpty(inboxFrames, inboxCommits, inboxWakes, inboxInterrupt, inboxCompletions, inboxRetire, inboxOpen)
    /\ UNCHANGED << coreVars, scriptAttach >>

CoreNext ==
    \/ (scriptAttach.attached /\ PlatformTickPop /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ PlatformRouteUiToken /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ PlatformRouteRasterToken /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ PostInterrupt /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ PostWake /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ UiHandleFrame /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ UiHandleWake /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ UiHandleInterrupt /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ UiLifecyclePause /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ UiLifecycleResume /\ UNCHANGED scriptAttach)
    \/ (RasterRetireSurface /\ UNCHANGED scriptAttach)
    \/ (UiDidRetireSurface /\ UNCHANGED scriptAttach)
    \/ (RasterOpenSurface /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ UiApplySurfaceOpened /\ UNCHANGED scriptAttach)
    \/ (RasterRunUiFrame /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ UiFinishRasterFrameActivate /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ UiFinishRasterFrameNormal /\ UNCHANGED scriptAttach)
    \/ (RasterStartCompositorFrame /\ UNCHANGED scriptAttach)
    \/ (RasterCompositorContinue /\ UNCHANGED scriptAttach)
    \/ (RasterCompositorHandoff /\ UNCHANGED scriptAttach)
    \/ (scriptAttach.attached /\ UiHandleCommitCompositorState /\ UNCHANGED scriptAttach)
    \/ UiAcceptScriptFrame
    \/ UiCompleteScriptFrame
    \/ UiSurfacePause
    \/ UiDropStaleScriptTick
    \/ UiDetachScript
    \/ UiAttachScript
    \/ BoundReached

\* A timer deadline or a Raster request claims the idle window. Model one
\* preparation per callback token to keep these extra turns bounded.
UiPrepareContent ==
    /\ compExpected /= NONE
    /\ uiCompGen = compActiveGen
    /\ ~uiPaused
    /\ prefetch.window = "idle"
    /\ prefetch.lastToken /= compExpected
    /\ prefetch' = [window |-> "preparing", pending |-> TRUE, lastToken |-> compExpected]
    /\ UNCHANGED coreVars

\* on_frame can find no active surface or no frame output from run_session.
\* Neither path finishes the scheduler's frame or changes the platform token.
UiAbortPrefetch ==
    /\ prefetch.pending
    /\ prefetch' = [prefetch EXCEPT !.window = "idle", !.pending = FALSE]
    /\ UNCHANGED coreVars

UiPublishPrefetch ==
    /\ prefetch.pending
    /\ uiSurfaceOpen
    /\ prefetch' = [prefetch EXCEPT !.window = "ready", !.pending = FALSE]
    /\ UNCHANGED coreVars

RasterInstallPrefetch ==
    /\ prefetch.window = "ready"
    /\ rasterPc = "rendering"
    /\ rasterGen = compActiveGen
    /\ prefetch' = [prefetch EXCEPT !.window = "idle"]
    /\ UNCHANGED coreVars

\* Occluded finite motion deadline arms only when unpaused and neither UI nor Raster owns vsync.
UiArmMotionDeadline ==
    /\ ~uiPaused
    /\ schedArmed = NONE
    /\ compExpected = NONE
    /\ uiCompGen = NONE
    /\ motionDeadline = "idle"
    /\ motionDeadline' = "armed"
    /\ UNCHANGED << coreVars, prefetch >>

\* Motion deadline fires without touching vsync tokens or CompositorMode; only runs while unpaused
\* and when CompositorMode does not hold ownership (never double-advances with Raster).
UiSettleMotionDeadline ==
    /\ motionDeadline = "armed"
    /\ ~uiPaused
    /\ compExpected = NONE
    /\ uiCompGen = NONE
    /\ motionDeadline' = "idle"
    /\ UNCHANGED << coreVars, prefetch >>

\* ---------------------------------------------------------------------------
\* 19. Boot-phase native_surface_ready queueing, DropWait fast-ack, and surface registration
\*     (surface_core.rs, shared_raster.rs)
\* ---------------------------------------------------------------------------

BootQueueSurfaceReady ==
    /\ ~bootState.bound
    /\ ~bootState.queuedReady
    /\ ~bootState.pendingAck
    /\ bootState' = [bootState EXCEPT !.queuedReady = TRUE]
    /\ UNCHANGED << coreVars, prefetch, motionDeadline >>

\* Surface destruction before registration completes removes the undelivered native_surface_ready
\* and resolves retirement immediately without blocking on UI open.
BootFastAckRetire ==
    /\ ~bootState.bound
    /\ bootState.queuedReady
    /\ ~bootState.pendingAck
    /\ bootState' = [bootState EXCEPT !.queuedReady = FALSE]
    /\ UNCHANGED << coreVars, prefetch, motionDeadline >>

\* Surface registration completes; any queued native_surface_ready becomes eligible for RasterOpenSurface.
BootBindInbox ==
    /\ ~bootState.bound
    /\ bootState' = [bootState EXCEPT !.bound = TRUE]
    /\ UNCHANGED << coreVars, prefetch, motionDeadline >>

\* After surface registration, platform requests surface destruction and waits for SharedRasterEngine.
PostBindRequestRetire ==
    /\ bootState.bound
    /\ rasterSurfaceOpen
    /\ ~bootState.pendingAck
    /\ bootState' = [bootState EXCEPT !.pendingAck = TRUE]
    /\ UNCHANGED << coreVars, prefetch, motionDeadline, hostClock >>

\* ---------------------------------------------------------------------------
\* 20. Async host vsync dispatch channel & surface-nil / clock-rebind preservation
\*     (iOS vsync.rs DisplayLink + ImpastoHost.swift FrameClock,
\*      Android vsync.rs FrameClock + FrameScheduler.kt)
\*
\* Exact bisimulation of monotonic order tags (C-01):
\*   Whenever a newer inline main-thread request/cancel supersedes an already-queued
\*   async DispatchQueue/Handler message, `asyncFresh` flips to FALSE (order < latestOrder).
\*   HostDeliverAsync drops stale messages (!asyncFresh), preventing an earlier async
\*   Raster request from clobbering a newer inline UI token.
\*
\* Surface-nil / clock-rebind preservation (C-02):
\*   HostSurfaceToggle models host surface detach/nil and CADisplayLink/Choreographer
\*   rebind. Neither drops `hostTok`, and incoming requests still update `hostTok`
\*   even when `~surfaceReady`.
\* ---------------------------------------------------------------------------

HostDeliverAsync ==
    /\ hostClock.asyncTok /= NONE
    /\ hostClock' = IF hostClock.asyncFresh
                    THEN [hostClock EXCEPT
                              !.hostTok = IF hostClock.asyncIsCancel THEN NONE ELSE hostClock.asyncTok,
                              !.primedByTouch = IF hostClock.asyncIsCancel THEN FALSE ELSE hostClock.primedByTouch,
                              !.asyncTok = NONE,
                              !.asyncIsCancel = FALSE,
                              !.asyncFresh = FALSE]
                    ELSE [hostClock EXCEPT
                              !.asyncTok = NONE,
                              !.asyncIsCancel = FALSE,
                              !.asyncFresh = FALSE]
    /\ UNCHANGED << coreVars, prefetch, motionDeadline, bootState >>

\* Main-thread touch input primes Choreographer / Soloist when no concrete token is pending
\* on the host clock yet (e.g. during ui-boot handoff or while Raster is in flight)
\* (Android ImpastoView.kt -> FrameScheduler.primeTouch(), OHOS OhosVsyncDriver::prime_touch()).
HostPrimeTouch ==
    /\ hostClock.surfaceReady
    /\ hostClock.hostTok = NONE
    /\ ~hostClock.primedByTouch
    /\ hostClock' = [hostClock EXCEPT !.primedByTouch = TRUE]
    /\ UNCHANGED << coreVars, prefetch, motionDeadline, bootState >>

\* Host surface becomes nil (retireSurface) or rebinds its display-link/Choreographer.
\* `hostTok` and `asyncTok` are preserved across both transitions.
HostSurfaceToggle ==
    /\ hostClock' = [hostClock EXCEPT !.surfaceReady = ~hostClock.surfaceReady]
    /\ UNCHANGED << coreVars, prefetch, motionDeadline, bootState >>

\* Synchronize hostClock with a CoreNext transition on `vsyncPending`.
\* - Pop (vsyncPending -> NONE while vsyncInFlight changes): host clock fired and consumed its token;
\*   returning `consumedOrder` from `nativeOnVsync` advances `latestOrder` in `FrameScheduler.deliver()`,
\*   invalidating any stale queued async `onMain { frames.update(oldOrder, pending) }` message (`asyncFresh = FALSE`).
\* - No change to vsyncPending: hostClock unchanged.
\* - Change to vsyncPending (request or cancel): either delivered inline on main thread
\*   (superseding any queued async message by marking asyncFresh = FALSE) or queued asynchronously
\*   from Raster thread (only when no fresh async message is already queued).
HostSyncInline ==
    IF vsyncPending' = vsyncPending THEN
        hostClock
    ELSE IF vsyncPending' = NONE /\ vsyncInFlight' = vsyncPending THEN
        [hostClock EXCEPT
             !.hostTok = NONE,
             !.primedByTouch = FALSE,
             !.asyncFresh = FALSE]
    ELSE
        [hostClock EXCEPT
             !.hostTok = vsyncPending',
             !.primedByTouch = IF vsyncPending' = NONE THEN FALSE ELSE hostClock.primedByTouch,
             !.asyncFresh = FALSE]

HostSyncAsync ==
    /\ vsyncPending' /= vsyncPending
    /\ ~(vsyncPending' = NONE /\ vsyncInFlight' = vsyncPending)
    /\ ~hostClock.asyncFresh
    /\ vsyncPending' \in RasterToks \/ vsyncPending' = NONE
    /\ hostClock' = [hostClock EXCEPT
                         !.asyncTok = IF vsyncPending' = NONE THEN vsyncPending ELSE vsyncPending',
                         !.asyncIsCancel = (vsyncPending' = NONE),
                         !.asyncFresh = TRUE]

Next ==
    \/ (BootQueueSurfaceReady /\ UNCHANGED << hostClock, scriptAttach >>)
    \/ (BootFastAckRetire /\ UNCHANGED << hostClock, scriptAttach >>)
    \/ (BootBindInbox /\ UNCHANGED << hostClock, scriptAttach >>)
    \/ (PostBindRequestRetire /\ UNCHANGED scriptAttach)
    \/ (HostDeliverAsync /\ UNCHANGED scriptAttach)
    \/ (HostPrimeTouch /\ UNCHANGED scriptAttach)
    \/ (HostSurfaceToggle /\ UNCHANGED scriptAttach)
    \/ /\ bootState.bound
       /\ CoreNext
       /\ (vsyncPending' = NONE /\ vsyncInFlight' = vsyncPending) =>
              (hostClock.hostTok = vsyncPending \/ hostClock.primedByTouch)
       /\ bootState' = [
              bootState EXCEPT
                  !.queuedReady = IF rasterSurfaceOpen' THEN FALSE ELSE @,
                  !.pendingAck = IF rasterSurfaceOpen /\ ~rasterSurfaceOpen' THEN FALSE ELSE @
          ]
       /\ prefetch' = IF compExpected' = NONE \/ compActiveGen' /= compActiveGen
                      THEN EmptyPrefetch ELSE prefetch
       /\ motionDeadline' = IF uiPaused' \/ schedArmed' /= NONE \/ compExpected' /= NONE \/ uiCompGen' /= NONE
                            THEN "idle" ELSE motionDeadline
       /\ (hostClock' = HostSyncInline \/ HostSyncAsync)
    \/ /\ bootState.bound /\ scriptAttach.attached /\ UiPrepareContent /\ UNCHANGED << motionDeadline, bootState, hostClock, scriptAttach >>
    \/ /\ bootState.bound /\ UiAbortPrefetch /\ UNCHANGED << motionDeadline, bootState, hostClock, scriptAttach >>
    \/ /\ bootState.bound /\ scriptAttach.attached /\ UiPublishPrefetch /\ UNCHANGED << motionDeadline, bootState, hostClock, scriptAttach >>
    \/ /\ bootState.bound /\ RasterInstallPrefetch /\ UNCHANGED << motionDeadline, bootState, hostClock, scriptAttach >>
    \/ /\ bootState.bound /\ scriptAttach.attached /\ UiArmMotionDeadline /\ UNCHANGED << bootState, hostClock, scriptAttach >>
    \/ /\ bootState.bound /\ scriptAttach.attached /\ UiSettleMotionDeadline /\ UNCHANGED << bootState, hostClock, scriptAttach >>

Spec == Init /\ [][Next]_vars

\* ---------------------------------------------------------------------------
\* Safety Invariants
\* ---------------------------------------------------------------------------

\* At most one owner (UI FrameScheduler or Raster CompositorMode) holds an active vsync token.
SingleVsyncOwner ==
    ~(schedArmed /= NONE /\ compExpected /= NONE)

\* Every UI token that FrameScheduler believes is armed is still deliverable on the
\* platform clock, in-flight in the router, or waiting for SurfaceCore::on_vsync_tick.
NoOrphanedUiToken ==
    schedArmed /= NONE =>
        (  vsyncPending = schedArmed
        \/ vsyncInFlight = schedArmed
        \/ schedArmed \in inboxFrames )

\* Every Raster compositor token that CompositorMode expects is still deliverable on the
\* platform clock, in-flight in the router, queued on Raster, or actively rendering.
NoOrphanedCompositorToken ==
    compExpected /= NONE =>
        (  vsyncPending = compExpected
        \/ vsyncInFlight = compExpected
        \/ compExpected \in rasterCompQueue
        \/ (rasterPc = "rendering" /\ rasterTok = compExpected) )

\* UI compositor ownership matches CompositorMode generation or holds an undelivered handoff commit.
CompositorOwnershipConsistent ==
    /\ (compExpected /= NONE => uiCompGen /= NONE /\ uiCompGen = compActiveGen)
    /\ (uiCompGen /= NONE /\ compExpected = NONE => uiCompGen \in inboxCommits)

\* A window in Preparing has a live UI turn that can publish or clear it.
NoOrphanedPrefetch ==
    (prefetch.window = "preparing") = prefetch.pending

\* Occluded motion deadline never coexists with pause, armed UI vsync, or Raster CompositorMode.
MotionDeadlineSingleOwner ==
    motionDeadline = "armed" =>
        (~uiPaused /\ schedArmed = NONE /\ compExpected = NONE /\ uiCompGen = NONE)

\* Before surface registration completes, no surface can be opened or awaiting Raster retirement;
\* once a surface is open/opening on Raster or UI, registration must have occurred and queuedReady is drained.
BootSurfaceAckSafe ==
    /\ (~bootState.bound =>
            (~rasterSurfaceOpen /\ ~uiSurfaceOpen /\ ~inboxOpen /\ ~inboxRetire /\ ~bootState.pendingAck))
    /\ ((rasterSurfaceOpen \/ uiSurfaceOpen \/ inboxOpen) =>
            (bootState.bound /\ ~bootState.queuedReady))

\* Whenever Rust holds a pending vsync token and no fresh async host dispatch is still queued,
\* the platform host clock must hold that exact token regardless of surfaceReady/rebind (C-01, C-02).
HostPendingTokenPreserved ==
    (vsyncPending /= NONE /\ ~hostClock.asyncFresh) =>
        (hostClock.hostTok = vsyncPending)

\* No stale or phantom UI token may overwrite the host clock when Rust is idle.
HostNoPhantomToken ==
    (vsyncPending = NONE /\ ~hostClock.asyncFresh) =>
        (hostClock.hostTok = NONE)

\* A detached or evicted surface holds neither an armed/in-flight UI frame nor CompositorMode ownership.
DetachedOwnsNoVsync ==
    ~scriptAttach.attached =>
        (schedArmed = NONE /\ ~schedInFlight /\ compExpected = NONE /\ uiCompGen = NONE)

====
