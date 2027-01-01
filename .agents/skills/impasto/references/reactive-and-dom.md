# Reactive Runtime, JSX Compiler & Native DOM

Canonical sources:
- Public export list: [`crates/javascript/src/api.rs`](../../../../crates/javascript/src/api.rs)
- Generated TS declarations: [`crates/javascript/src/session/declarations.rs`](../../../../crates/javascript/src/session/declarations.rs)
- Rust reactive graph: [`crates/javascript/src/reactive/mod.rs`](../../../../crates/javascript/src/reactive/mod.rs)
- QuickJS bindings: [`crates/javascript/src/runtime/quickjs/reactive/mod.rs`](../../../../crates/javascript/src/runtime/quickjs/reactive/mod.rs), [`store.rs`](../../../../crates/javascript/src/runtime/quickjs/store/mod.rs), [`selector.rs`](../../../../crates/javascript/src/runtime/quickjs/selector.rs), [`resource.rs`](../../../../crates/javascript/src/runtime/quickjs/resource.rs), [`loading.rs`](../../../../crates/javascript/src/runtime/quickjs/loading.rs)
- JSX compiler & control flow: [`crates/javascript/src/bundler/jsx.rs`](../../../../crates/javascript/src/bundler/jsx.rs), [`crates/javascript/src/session/player/vm/dom/flow.rs`](../../../../crates/javascript/src/session/player/vm/dom/flow.rs)

---

## 1. Public `"impasto"` Exports (84 exact exports)

### Reactive Primitives (Rust-backed)

| Export | Signature & Behavior |
|---|---|
| `signal` | `<V>(value: V, options?: { equals?: false \| ((prev: V, next: V) => boolean) }) => Signal<V>`. Callable `s()`, `.set(v)`, `.update(prev => next)`. |
| `computed` | `<V>(compute: () => V \| Promise<V>, options?: { equals?: ...; initialValue?: V }) => Accessor<V>`. Lazy pull-on-read; supports **async Promise-returning memos** with suspension into `<Loading>` and error propagation into `<ErrorBoundary>`. Safe to read inside `<Canvas draw>` (lazy memo evaluation does not trigger `DrawSideEffect`). |
| `effect` | `(fn: () => void \| Dispose) => void`. Returning a function auto-registers cleanup. Runs after render effects. |
| `flush` | `(): void` drains pending updates synchronously; `flush<V>(run: () => V): V` auto-batches writes then drains. |
| `untracked` | `<V>(run: () => V) => V`. Reads signals/stores without subscribing. |
| `cleanup` | `(dispose: Dispose) => void`. Registers disposal callback on the active reactive owner. |
| `store` | `<T extends object>(initial: T) => [Store<T>, SetStore<T>]`. Plain objects use a native QuickJS exotic class (`StoreObject`, zero JS Proxy overhead); arrays use a native-backed Proxy (`Array.isArray`, `<Each>`, `JSON.stringify` compatible). Property-level fine-grained tracking. |
| `produce` | `<T>(fn: (draft: T) => void) => StoreModifier<T>`. Mutate draft cleanly (`draft.items.unshift(...)`, `splice`, nested assignments); draft proxies are unwrapped on write and revoked after `produce` returns. |
| `reconcile` | `<T>(next: T, options?: { key?: string \| null; merge?: boolean }) => StoreModifier<T>`. Diffs incoming snapshots in place while preserving keyed row object identity. |
| `unwrap` | `<T>(value: T) => T`. Unwraps a store proxy to its raw JS object/array (ideal before `JSON.stringify` persistence). |
| `selector` | `<K>(source: Accessor<K>, equals?: (key: K, val: K) => boolean) => (key: K) => boolean`. $O(1)$ per-key boolean subscription (at most 2 downstream notifications per selection change). |
| `resource` | `(fetch, opts?) \| (keyOrAccessor, fetch, opts?) => Resource<V>`. `fetch` receives `{ signal: AbortSignal, refetching: boolean }`. Methods: `res()`, `.loading()`, `.error()`, `.state()` (`"unresolved"\|"pending"\|"ready"\|"refreshing"\|"errored"`), `.refetch()`, `.mutate(v)`. |
| `context` | `<V>(initial?: V) => Context<V>`. Callable (`MyCtx()`) to read nearest value; `<MyCtx.Provider value={v}>` to provide. |
| `ErrorBoundary` | `<ErrorBoundary fallback={(error, reset) => Child}>{children}</ErrorBoundary>`. Catches sync & async computation errors. |
| `Loading` | `<Loading fallback={Child}>{children}</Loading>`. Async suspension boundary keeping children alive under a child owner while an async `computed` settles. |
| `isPending` | `(read: () => unknown) => boolean`. Probes whether reading touches an unsettled async computation without suspending. |
| `split` | `<P extends object, K extends keyof P>(props: P, ...keys: K[][]) => Partial<P>[]`. Getter-preserving prop splitting. |

> `root`, `owner`, and `withOwner` exist internally in `crates/javascript` and are **not** exported by `"impasto"`. Ownership scopes are created by `mount()`, `<If>`, `<Each>`, `<Loading>`, `<List>`, and `registerTopLayer()`.

### JSX Primitives, Control Flow & Entrypoint

- **App Mount**: `mount(app: () => Child) => Dispose`
- **Host Primitives** (must be imported PascalCase from `"impasto"`):
  `View`, `Stack`, `Text`, `Scroll`, `Image`, `Overlay`, `Input`, `Canvas`, `ShaderEffect`, `PlatformView`, `List`.
- **Ambient Global Control Flow** (no import required):
  - `<If when={cond} else={fallback}>{children | ((val: Accessor<NonNullable<V>>) => Child)}</If>`
  - `<Each of={items} key={(item, index) => k}>{(item: Accessor<V>, index: Accessor<number>) => Child}</Each>`
- **Compiler Runtime (`"impasto:rt"`)**: `list`, `element`, `text`, `append`, `insert`, `prop`, `bindProp`, `spread`, `component`, `cond`, `each`, `merge`, `setup`, `metaUrl`, `ref`, `font`, `vector`, `compileHotFactory`.
- **Prop Reactivity Rule**: Never destructure or read reactive props once in a component body (`const x = props.x` triggers a compiler warning). Read `props.x` inside JSX, `computed`, `effect`, or closures.

---

## 2. Host `Node` Handle, Props & Events

### `Node` Methods (obtained via `ref={(node) => ...}` or `ref={nodeSignal}`)
- Focus & layout: `focus()`, `blur()`, `rect()`, `sceneRect()`, `toLocal(point)`
- Scrolling: `scrollTo(x, y, animated?)`, `fling(vx, vy)`
- Text & selection: `getText()`, `setText(text)`, `textLength()`, `caretAt(point)`, `wordRange(unit)`, `selectionRects(start, end)`, `copyTextRange(start, end)`, `setSelection(start, end)`, `selectAll()`, `clearSelection()`, `copySelection()`

### Common `ViewProps`
- **Styling & interactive states**: `class`, `classList`, `style`, `hoverStyle`, `activeStyle`, `focusStyle`, `focusVisibleStyle`, `disabledStyle`, `selectedStyle`, `checkedStyle`, `state` (`Record<string, boolean>`), `group`, `data-*` attributes.
- **Layout, accessibility & hit-testing**: `ref`, `role`, `accessibilityLabel`, `accessibilityHint`, `accessibilityValue`, `accessibilityElementsHidden`, `testID`, `repaintBoundary`, `focusable`, `focusGroup` (`{ orientation, loop }`), `selectionArea`, `inlineAlign`, `inlineAlt`, `pointerEvents`, `layoutInset`, `hitSlop`, `dragClaim` (`"none"|"horizontal"|"free"`), `recognizers` (`tap`, `drag`, `longPress`, `dragPointers`, `longPressPointers`, `doubleTapMs`, `swipe`, `rotate`).
- **Events**: `onClick`/`Capture`, `onSecondaryClick`/`Capture`, `onPress`, `onRelease`, `onHover`, `onLeave`, `onPointerEnter`/`Leave`/`Capture`, `onPointerDown`/`Move`/`Up`/`Cancel`/`Capture`, `onDragBegin`/`By`/`End`, `onWheel`/`Capture`, `onLongPress`, `onDoubleTap`, `onZoom`, `onSwipe`, `onRotate`, `onFocus`, `onBlur`, `onKey`, `onKeyDown`/`Capture`, `onKeyUp`/`Capture`, `onScroll`, `observeScrollOffset`, `onLayout`, `onText`, `onComposing`, `onTextReplaced`, `onLink`.

### Element-Specific Props
- **`<Text>`**: `value?: string | number`, `selectable?: boolean`. **Rule:** never pass both `value` and `children` on the same `<Text>` — pick one.
- **`<Input>`**: `value`, `placeholder`, `multiline`, `secure`, `readOnly`, `keyboardType`, `returnKeyType`, `autofill`, `onChange`, `onSubmit`, `onImeAction`, `onSelectionChange`.
- **`<Image>`**: `source: string | ImageAsset`, `objectFit` (`"cover"|"contain"|"fill"|"none"|"scale-down"`), `tintColor`, `onLoad`/`onImageLoad`, `onError`/`onImageError`.
- **`<Overlay>`**: `anchor?: Node | null`, `placement?: string` (`"top"|"bottom"|"left"|"right"` + optional `"-start"|"-center"|"-end"`), `onPressOutside`, `onCancel`.
- **`<PlatformView>`**: `kind: string`, `clipPath?: string`.

---

## 3. Window, Platform, Lifecycle, Input & Debug APIs

- **Reactive platform signals** (no manual `onLayout` mirroring needed):
  - `windowMetrics()`: `width`, `height`, `pixelWidth`, `pixelHeight`, `scale`, `devicePixelRatio`, `safeAreaInsets`, `viewInsets`, `padding`, `systemGestureInsets`, `displayId`, `refreshRate`, `displayFeatures`, `keyboardAnimation`, `keyboardOcclusion`.
  - `platformSettings()`: `colorScheme`, `brightness`, `boldText`, `highContrast`, `textScale`, `reduceMotion`, `reduceTransparency`, `locale`, `direction`.
  - `colorScheme()`, `token(name)()`.
- **Theming**: `setTheme(theme)`, `setColorScheme("light" | "dark")`.
- **Frame, motion & refresh rate**:
  - **Native motion (preferred)**: `motionValue`, `add`, `subtract`, `multiply`, `divide`, `modulo`, `interpolate`, `diffClamp`, `bindMotion`, `bindScroll`, `timing`, `spring`, `decay`, `keyframes`, `delay`, `sequence`, `parallel`, `stagger`, `loop`, `play`, `animate`, `createMotion`, `invalidateCanvas` — see [animation-and-motion.md](animation-and-motion.md).
  - **Shared JS frame loops**: `createFrameClock(opts?)`, `createAnimationLoop(step, opts?)` (multiplexed onto one `rAF`, auto-cleans up on owner disposal, respects `reduceMotion`, sleeps at 0 FPS when idle, never blocks compositor scrolling).
  - **Low-level frame hooks**: global `requestAnimationFrame(nowMs)` / `cancelAnimationFrame(id)` (`nowMs` aligned with `performance.now()`); `onFrame(cb: (dtMs) => void)` (passive per-frame observer — does **not** schedule vsync frames by itself, reports truthful unclamped elapsed `dtMs`, and blocks off-thread compositor scrolling via `GlobalFrameHook`; must pair with `requestFrame()`); `onLayout(cb)`; `setFrameRatePolicy("high"|"adaptive"|"60"|"30"|"24")`; `requestFrameRate(policy) => Dispose`.
  - **Legacy imperative**: `animate(node, prop, from, to, stiffness, damping, retarget?) => number` and `stopAnimation(id)`.
- **Input, overlays & back navigation**: `pointerPosition()`, `focused()`, `dismissKeyboard()`, `bindKeymap(node, bindings, handler) => Dispose`, `registerTopLayer(nodeOrRenderFn) => Dispose`, `compositionCapabilities(kind)`, `onBack(cb) => Dispose`, `onBackGesture(cb: (phase, value) => boolean | void) => Dispose`, `setBackEnabled(enabled)`.
- **Image cache**: `prefetchImage(source)`, `clearImageCache(scope?: "memory"|"disk"|"all")`.
- **Debug helpers**: `debug.snapshot(maxNodes?)`, `debug.layoutIssues()`, `debug.memory()`, `debug.sceneRect(id)`, `debug.rect(node)`, `debug.setPointerTrace(enabled, consume)`, `debug.lastPointer()`, `debug.probe(x, y)`, `debug.setDebugOwned(node, owned)`, `debug.nodeDetail(id)`.
