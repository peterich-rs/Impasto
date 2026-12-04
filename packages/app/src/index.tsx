import { createContext, createRenderEffect, createSignal, Errored, onCleanup, useContext, type Accessor } from "solid-js";
import { scene, SubtreeVisibleContext, type NodeHandle, type UIChildren } from "@impasto/solid-renderer";
import {
  ErrorPage, installErrorHooks, messageOf, stackOf, OverlayRoot, ThemeProvider, ToastProvider, View,
  type ThemeProviderProps,
} from "@impasto/solid-ui";
import { createRouter, type RouteDef, type Router } from "@impasto/solid-router";

export type AppServices = {
  getInitialUrl?: () => string | null;
  subscribeUrl?: (receive: (url: string) => void) => () => void;
  subscribeActive?: (receive: (active: boolean) => void) => () => void;
  restoration?: {
    get(key: string): string | null;
    set(key: string, value: string | null): void;
  };
};

const AppActiveContext = createContext<Accessor<boolean>>(() => true);

export function useAppActive(): Accessor<boolean> {
  return useContext(AppActiveContext);
}

export function createAppRouter(
  routes: readonly RouteDef[],
  options: NonNullable<Parameters<typeof createRouter>[1]> & { restorationKey: string },
  services?: AppServices,
): Router {
  const { restorationKey, ...navigation } = options;
  const storage = services?.restoration;
  return createRouter(routes, {
    ...navigation,
    linking: navigation.linking ?? (services?.getInitialUrl === undefined && services?.subscribeUrl === undefined),
    restoration: navigation.restoration ?? (storage && {
      key: restorationKey,
      get: key => storage.get(key),
      set: (key, value) => storage.set(key, value),
    }),
  });
}

export type AppRootProps = {
  dismissKeyboardOnBackgroundTap?: boolean;
  theme?: Omit<ThemeProviderProps, "children" | "root">;
  router?: Router;
  services?: AppServices;
  errorFallback?: (error: unknown, reset: () => void) => UIChildren;
  children?: UIChildren;
};

export function AppRoot(props: AppRootProps): NodeHandle {
  const parentVisible = useContext(SubtreeVisibleContext);
  const [active, setActive] = createSignal(true);
  const visible = () => parentVisible() && active();
  onCleanup(installErrorHooks());
  createRenderEffect(
    () => props.dismissKeyboardOnBackgroundTap ?? true,
    dismiss => scene.setBlurOnOutsideTap(dismiss),
  );
  createRenderEffect(
    () => [props.router, props.services] as const,
    ([router, services]) => {
      if (!router || !services || router.linking) return;
      const navigate = (url: string, type: "push" | "reset") => {
        void router.navigate({ type, path: url }).catch(error => console.warn("Route guard failed", error));
      };
      const initial = services.getInitialUrl?.();
      if (initial) navigate(initial, "reset");
      return services.subscribeUrl?.(url => navigate(url, "push"));
    },
  );
  createRenderEffect(
    () => props.services?.subscribeActive,
    subscribe => {
      setActive(true);
      return subscribe?.(setActive);
    },
  );
  onCleanup(() => {
    scene.setBlurOnOutsideTap(false);
  });
  return (
    <ThemeProvider {...props.theme} root>
      <OverlayRoot>
        <ToastProvider>
          <AppActiveContext value={active}>
            <SubtreeVisibleContext value={visible}>
              <View style={{ flex: 1, minHeight: 0 }}>
                <Errored fallback={(error, reset) => props.errorFallback
                  ? <View style={{ flex: 1, minHeight: 0 }}>{props.errorFallback(error, reset)}</View>
                  : <ErrorPage message={messageOf(error)} stack={stackOf(error)} retry={reset} />
                }>
                  {props.children as NodeHandle}
                </Errored>
              </View>
            </SubtreeVisibleContext>
          </AppActiveContext>
        </ToastProvider>
      </OverlayRoot>
    </ThemeProvider>
  );
}
