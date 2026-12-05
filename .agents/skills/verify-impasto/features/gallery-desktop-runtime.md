# Gallery desktop runtime

Gallery desktop runtime launches Impasto's flagship Solid 2.0 + QuickJS + Metal watchlist app on macOS, renders routes via `embedder-macos`, supports `impasto://` deep links, and validates interactive navigation and gestures via `impasto test`.

## Sub-features

- `gallery-launch` boots Gallery in an isolated `embedder-macos` window with authenticated DevTools v2 ready.
- `gallery-snapshot-probe` reads the live scene tree, checks layout issues, and hit-tests coordinates via DevTools RPC.
- `gallery-capture` captures a real Metal first frame (`frame.png` + `frame.json`) with `IMPASTO_INSPECT`.
- `gallery-deeplink` opens a specific route directly via `--url impasto://<route>`.
- `gallery-interactions` exercises tab switching, sector breadth toggle, filters, search, and stock detail push/pop in QuickJS.

## How to get to it (user POV)

- Run `just host` (or launch `target/debug/macos --js examples/gallery-solid/dist/quotes.js crates/embedder/macos/assets`) to open the macOS Gallery window.
- Launch with `--url "impasto://stock/00700.HK"` (or `impasto://watchlist`, `impasto://account`, `impasto://settings`, `impasto://search`) to open a deep-linked route directly.
- Tap Watchlist filters, sector breadth, stock rows, Search, Account, or Settings tabs inside the app (verified deterministically via `impasto --project examples/gallery-solid test tests/quotes.interactions.test.ts`).

## Driving it with control-impasto

Preconditions:

- `control-impasto build --app gallery` has built `target/debug/impasto`, `target/debug/macos`, and `examples/gallery-solid/dist/quotes.js`.
- For live `launch` and `capture` bullets, the macOS main display is awake and unlocked (`CGDisplayIsAsleep == 0`, `CGDisplayIsActive == 1`); `gallery-interactions` (`impasto test`) runs headless without an awake display.
- `RUN_ID` is exported to a unique string and `EVIDENCE="/tmp/impasto-verify-evidence/$RUN_ID/gallery-desktop-runtime"`.

- **Launch live host.** Start Gallery in an isolated DevTools discovery dir. Run `.agents/skills/verify-impasto/scripts/control-impasto launch --run-id "$RUN_ID" --app gallery`. Exit code `0` and JSON output report `pid`, `port`, non-zero `root_rect`, and `frames_seen >= 1`.
- **Health check.** Confirm process ownership and DevTools v2 health. Run `.agents/skills/verify-impasto/scripts/control-impasto doctor --run-id "$RUN_ID"`. Exit code `0` and JSON report `"ok": true`, `"git_rev_matches": true`, and `"errors": 0`.
- **Inspect live tree.** Dump and summarize the rendered view tree. Run `.agents/skills/verify-impasto/scripts/control-impasto snapshot --run-id "$RUN_ID" --out "$EVIDENCE/watchlist-snapshot.json"`. Output contains `root_rect` (`430x932`), non-zero `node_count`, and Watchlist labels (`综合指数`, `自选`, `账户`, `设置`).
- **Check layout issues.** Query layout diagnostics over DevTools v2. Run `.agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" view.layout_issues --out "$EVIDENCE/layout-issues.json"`. Exit code `0` and `$EVIDENCE/layout-issues.json` is written with an `issues` array.
- **Hit-test probe.** Probe a scene point inside the Watchlist bounds. Run `.agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" view.probe '{"x":200,"y":120}' --out "$EVIDENCE/probe.json"`. Output JSON contains the probed `point` and a non-empty hit-test chain.
- **One-shot Metal capture.** Render the initial `/watchlist` frame to PNG + `frame.json`. Run `.agents/skills/verify-impasto/scripts/control-impasto capture --app gallery --width 430 --height 932 --out "$EVIDENCE/watchlist-capture"`. Exit code `0`, `$EVIDENCE/watchlist-capture/frame.png` renders the Watchlist UI, and `$EVIDENCE/watchlist-capture/frame.json` reports `frame >= 1`, `draws > 0`, and non-empty `layers`.
- **Deep-link route.** Launch Gallery with a deep link to Tencent (`00700.HK`) and inspect the live tree. Run `.agents/skills/verify-impasto/scripts/control-impasto launch --run-id "${RUN_ID}-stock" --app gallery --url "impasto://stock/00700.HK"`, `.agents/skills/verify-impasto/scripts/control-impasto snapshot --run-id "${RUN_ID}-stock" --out "$EVIDENCE/stock-snapshot.json"`, and `.agents/skills/verify-impasto/scripts/control-impasto cleanup --run-id "${RUN_ID}-stock"`. `stock-snapshot.json` contains stock-detail labels (`分时`, `盘口`, `买入`, `卖出`).
- **Interactive UI journey.** Run the Solid + QuickJS interaction spec. Run `.agents/skills/verify-impasto/scripts/control-impasto cli --log "$EVIDENCE/interactions.log" -- --project examples/gallery-solid test tests/quotes.interactions.test.ts`. Exit code `0` and all 3 interaction tests pass.

## Gotchas

- `embedder-macos` uses AppKit `CADisplayLink` (`WindowClock` in `crates/embedder/macos/src/vsync.rs`), which does not tick while the macOS screen is locked or asleep (`CGDisplayIsAsleep == 1` / `CGDisplayIsActive == 0`). `control-impasto launch` and `capture` fail fast via CoreGraphics preflight when the display is asleep/locked instead of hanging for frame 1.
- Deep links require two slashes (`impasto://stock/00700.HK`); `initialPath()` in `examples/gallery-solid/src/app.tsx` strips `impasto://` to `/` and falls back to `/watchlist` for unrecognized paths.
- `/stock/:symbol`, `/account`, `/settings`, `/search`, `/order/:symbol`, and `/text-selection` are `lazy: () => import(...)` routes. A one-shot frame-1 `capture` on a lazy route can capture a frame before the dynamic chunk resolves; verify lazy deep links via `launch` + `snapshot` instead of relying solely on frame-1 `capture`.
- Gallery defaults to `"zh"` copy (`自选`, `账户`, `设置`) unless macOS `AsyncStorage` persisted `"en"` from an earlier manual run; do not assume English labels when checking `view.snapshot` on a machine that ran Gallery manually before.
- Do not synthesize macOS Accessibility mouse clicks without TCC trust (`AXIsProcessTrusted() == false`); interactive clicks, navigation pushes/pops, and list checks run via `impasto test`.
