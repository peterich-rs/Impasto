# App Manifest, Routing, Built-in Packages & CLI

Canonical sources:
- Manifest schema & validation: [`crates/cli/src/project/app.rs`](../../../../crates/cli/src/project/app.rs)
- CLI commands: [`crates/cli/src/main.rs`](../../../../crates/cli/src/main.rs), [`docs/guides/getting-started.md`](../../../../docs/guides/getting-started.md)
- Reference router & deep-link patterns: [`examples/gallery/src/ui/router.tsx`](../../../../examples/gallery/src/ui/router.tsx), [`examples/gallery/src/app.tsx`](../../../../examples/gallery/src/app.tsx), [`examples/showcase/src/app.tsx`](../../../../examples/showcase/src/app.tsx)

---

## 1. `app.toml` Schema & Platform Entrypoints

Top-level keys (`deny_unknown_fields`):
- Required/core: `name`, `version`, `targets` (`["macos", "ios", "android"]`), `assets` (default `"assets"`).
- Build & customization: `defines`, `branding` (`icon`, `icon_background`, `launch_background`, `launch_background_dark`), `flavors.<name>` (`application_id`, `bundle_id`, `display_name`, `defines`, `branding`).
- Platform blocks:
  - `[macos]`: `bundle_id`, `usage_descriptions`, `entitlements`, and `[macos.window]` (`title`, `width`, `height`, `min_width`, `min_height`, `autosave_name`).
  - `[android]`: `application_id`, `version_code`, `abis`, `deep_links`, `permissions`.
  - `[ios]`: bundle/signing/entitlements settings.
- Dependencies & native plugins: `[dependencies]` (every directly imported `@impasto/*` package, including test-only imports, must be declared as `"builtin"` or a version/path/git spec), `[plugins]`.
- **Removed tables**: `[theme]` and `[i18n]` are rejected by `app.toml` validation; configure theme tokens via `setTheme(...)` and copy/i18n in application code.
- **Platform entrypoints**: `src/main.<target>.tsx` with automatic fallback to `src/main.tsx`.
- **Never edit `.impasto/`**: run `impasto sync` after changing `app.toml`, shaders, assets, or native bindings.

---

## 2. Routing, Deep Links & Back Gestures

Impasto intentionally ships **no built-in router module**; compose navigation from reactive primitives:

- **Stack router pattern** ([`examples/gallery/src/ui/router.tsx`](../../../../examples/gallery/src/ui/router.tsx)):
  - Route stack in `signal<readonly Route[]>`, rendered inside `<Stack>` + keyed `<Each key={r => r.id}>`.
  - `PageActive` `context<Accessor<boolean>>` pauses background subscriptions/timers on covered pages without unmounting them (preserving `<List>` scroll offsets and focused inputs across push/pop).
  - Exit transitions use `animate(view, { translateX: [from, windowMetrics().width] }, { stiffness: 230, damping: 26 })` (returning an `AnimationHandle` whose `.stop()` cancels cleanly and `.finished` settles once, automatically honoring `reduceMotion`).
  - Wire both `onBack(pop)` and predictive `onBackGesture((phase, value) => ...)` (`"start" | "progress" | "cancel" | "commit"`).
- **Responsive master/detail pattern** ([`examples/gallery/src/pages/stocks.tsx`](../../../../examples/gallery/src/pages/stocks.tsx), [`examples/showcase/src/app.tsx`](../../../../examples/showcase/src/app.tsx)):
  - Derive breakpoints reactively from `computed(() => windowMetrics().width >= 800)`.
- **Deep linking via `@impasto/linking`**:
  - Read initial route once at boot with `getInitialURL()` (strip `impasto://` scheme).
  - Subscribe to runtime deep links with `addEventListener("url", handler)` + `cleanup(() => removeEventListener("url", handler))`. Guard with `try/catch` if the app also runs in minimal headless hosts without the Linking event emitter.

---

## 3. Built-in `@impasto/*` Packages (27 packages under `packages/`)

| Category | Packages |
|---|---|
| UI, Animation & DevTools | `@impasto/glisse`, `@impasto/sakuga`, `@impasto/devtools` |
| Persistence & Data | `@impasto/storage`, `@impasto/sqlite`, `@impasto/file-system`, `@impasto/crypto` |
| Networking | `@impasto/http`, `@impasto/websocket`, `@impasto/connectivity` |
| Media & Native Views | `@impasto/audio`, `@impasto/video`, `@impasto/camera`, `@impasto/image-picker`, `@impasto/media-session`, `@impasto/webview` |
| System & Hardware | `@impasto/app-state`, `@impasto/biometrics`, `@impasto/clipboard`, `@impasto/geolocator`, `@impasto/haptics`, `@impasto/intl`, `@impasto/linking`, `@impasto/notifications`, `@impasto/permissions`, `@impasto/share`, `@impasto/system-info` |

---

## 4. `impasto` CLI Quick Reference

```sh
impasto create [--with-rust | --plugin --platforms ...]
impasto init-rust
impasto sync [--platform macos|ios|android]
impasto analyze [--platform ...] [--all-targets] [--deny-warnings] [--standard] [--framework]
impasto run [-d macos|android|ios|ios:<UDID>] [--debug|--release] [--no-watch] [--devtools] [--trace] [--define K=V] [--flavor NAME]
impasto build <bundle|macos|apk|appbundle|aar|ios|ios-archive|ipa|ios-xcframework> [--debug|--release] [--analyze-size] [--size-json] [--ios-simulator]
impasto pack <entry.tsx> <out.js>
impasto test [test-file] [--framework] [--platform ...] [--gpu] [--update-snapshots] [--watch] [--trace] [-k filter]
impasto add [--rust|--path|--git --tag] | remove | update | packages get
impasto devices | doctor | devtools | symbolicate | sdk-dist | clean
```
