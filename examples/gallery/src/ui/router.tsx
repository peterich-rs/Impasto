import {
  cleanup,
  context,
  effect,
  flush,
  onBack,
  onBackGesture,
  platformSettings,
  signal,
  Stack,
  View,
  windowMetrics,
  type Accessor,
  type AnimationHandle,
  type Child,
  type Node,
} from "impasto";
import { bindMotion, motionValue, play, spring } from "impasto/motion";

type Route = { id: number; path: string };
export type Router = ReturnType<typeof createRouter>;

const PageActive = context<Accessor<boolean>>(() => true);
export const usePageActive = PageActive;

export function createRouter(initial: string) {
  let nextId = 0;
  const entry = (path: string) => ({ id: nextId++, path });
  const stack = signal<readonly Route[]>([entry(initial)]);
  const exiting = signal<Route | null>(null);
  const exitOrigin = signal(0);
  const backProgress = signal(0);

  const clearExit = () => {
    flush(() => {
      exiting.set(null);
      exitOrigin.set(0);
      backProgress.set(0);
    });
  };

  const finishExit = (routeId: number) => {
    if (exiting()?.id === routeId) {
      clearExit();
    }
  };

  const reset = (path: string) => {
    clearExit();
    stack.set([entry(path)]);
  };

  const pop = (fromFraction = 0) => {
    const routes = stack();
    if (routes.length === 1) {
      if (routes[0]?.path === "/markets") return false;
      reset("/markets");
    } else {
      const leaving = routes.at(-1);
      clearExit();
      flush(() => {
        if (leaving && !platformSettings().reduceMotion) {
          exitOrigin.set(fromFraction * windowMetrics().width);
          exiting.set(leaving);
        }
        stack.set(routes.slice(0, -1));
      });
    }
    return true;
  };

  cleanup(onBack(() => pop(0)));
  cleanup(
    onBackGesture((phase, value) => {
      if (stack().length <= 1) return false;
      const clamped = Math.max(0, Math.min(1, value));
      if (phase === "start" || phase === "progress") {
        backProgress.set(clamped);
        return true;
      }
      if (phase === "cancel") {
        backProgress.set(0);
        return true;
      }
      if (phase === "commit") {
        const startFraction = backProgress();
        backProgress.set(0);
        return pop(startFraction);
      }
      return false;
    }),
  );

  return {
    stack,
    exiting,
    exitOrigin,
    backProgress,
    finishExit,
    depth: () => stack().length,
    reset,
    pop: () => pop(0),
    push: (path: string) => {
      clearExit();
      stack.update((routes) => [...routes, entry(path)]);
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

  return (
    <Stack class="min-h-0 min-w-0 flex-1">
      <Each of={routes()} key={(route) => route.id}>
        {(route) => {
          const active = () => props.router.stack().at(-1)?.id === route().id;
          const exiting = () => props.router.exiting()?.id === route().id;
          const peeking = () => {
            const stack = props.router.stack();
            return (
              props.router.backProgress() > 0 &&
              stack.length >= 2 &&
              stack.at(-2)?.id === route().id
            );
          };
          const node = signal<Node | null>(null);
          const translateX = motionValue(0);
          let activeHandle: AnimationHandle | null = null;
          let gestureActive = false;

          cleanup(() => {
            activeHandle?.stop();
            activeHandle = null;
            translateX.dispose();
          });

          effect(() => {
            const view = node();
            if (!view) return;
            return bindMotion(view, { translateX });
          });

          effect(() => {
            const view = node();
            const isExiting = exiting();
            const routeId = route().id;
            if (view && isExiting) {
              activeHandle?.stop();
              translateX.set(props.router.exitOrigin());
              const handle = play(
                spring(translateX, windowMetrics().width, {
                  stiffness: 230,
                  damping: 26,
                }),
              );
              activeHandle = handle;
              void handle.finished.then(({ finished }) => {
                if (activeHandle === handle) activeHandle = null;
                if (finished) props.router.finishExit(routeId);
              });
              return () => {
                handle.stop();
                if (activeHandle === handle) activeHandle = null;
              };
            }
          });

          effect(() => {
            if (!active() || exiting()) return;
            const progress = props.router.backProgress();
            if (progress > 0) {
              activeHandle?.stop();
              activeHandle = null;
              gestureActive = true;
              translateX.set(progress * windowMetrics().width);
            } else if (gestureActive) {
              gestureActive = false;
              activeHandle?.stop();
              activeHandle = play(
                spring(translateX, 0, { stiffness: 320, damping: 30 }),
              );
            }
          });

          return (
            <View
              class="absolute inset-0"
              ref={node}
              style={{
                visibility: active() || exiting() || peeking() ? "visible" : "hidden",
                pointerEvents: active() ? "auto" : "none",
              }}
              accessibilityElementsHidden={!active()}
            >
              <PageActive.Provider value={active}>{props.render(route().path)}</PageActive.Provider>
            </View>
          );
        }}
      </Each>
    </Stack>
  );
}
