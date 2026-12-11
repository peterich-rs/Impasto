import {
  animate, cleanup, context, effect, onBack, platformSettings, signal, Stack, stopAnimation, View, windowMetrics,
  type Accessor, type Child, type Node,
} from "impasto";

type Route = { id: number; path: string };
export type Router = ReturnType<typeof createRouter>;
const PageActive = context<Accessor<boolean>>(() => true);
export const usePageActive = PageActive;
const EXIT_MS = 225;

export function createRouter(initial: string) {
  let nextId = 0;
  const entry = (path: string) => ({ id: nextId++, path });
  const stack = signal<readonly Route[]>([entry(initial)]);
  const exiting = signal<Route | null>(null);
  let exitTimer: ReturnType<typeof setTimeout> | undefined;
  const clearExit = () => {
    clearTimeout(exitTimer);
    exiting.set(null);
  };
  cleanup(() => clearTimeout(exitTimer));
  const reset = (path: string) => {
    clearExit();
    stack.set([entry(path)]);
  };
  const pop = () => {
    const routes = stack();
    if (routes.length === 1) {
      if (routes[0]?.path === "/watchlist") return false;
      reset("/watchlist");
    } else {
      const leaving = routes.at(-1);
      clearExit();
      if (leaving && !platformSettings().reduceMotion) {
        exiting.set(leaving);
        exitTimer = setTimeout(clearExit, EXIT_MS);
      }
      stack.set(routes.slice(0, -1));
    }
    return true;
  };
  cleanup(onBack(pop));
  return {
    stack,
    exiting,
    depth: () => stack().length,
    reset,
    pop,
    push: (path: string) => {
      clearExit();
      stack.update(routes => [...routes, entry(path)]);
    },
    tabs: { select: (tab: string) => reset(`/${tab}`) },
  };
}

export function RouterView(props: { router: Router; render: (path: string) => Child }) {
  const routes = () => {
    const exiting = props.router.exiting();
    const stack = props.router.stack();
    return exiting && stack.at(-1)?.id !== exiting.id ? [...stack, exiting] : stack;
  };
  return <Stack class="min-h-0 min-w-0 flex-1">
    <Each of={routes()} key={route => route.id}>{route => {
      const active = () => props.router.stack().at(-1)?.id === route().id;
      const exiting = () => props.router.exiting()?.id === route().id;
      const node = signal<Node | null>(null);
      effect(() => {
        const view = node();
        if (view && exiting()) {
          const animation = animate(view, "translateX", 0, windowMetrics().width, 230, 26);
          cleanup(() => stopAnimation(animation));
        }
      });
      return <View class="absolute inset-0" ref={node}
        style={{ visibility: active() || exiting() ? "visible" : "hidden", pointerEvents: active() ? "auto" : "none" }}
        accessibilityElementsHidden={!active()}>
        <PageActive.Provider value={active}>{props.render(route().path)}</PageActive.Provider>
      </View>;
    }}</Each>
  </Stack>;
}
