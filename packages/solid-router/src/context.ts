import { createContext, useContext, type Accessor } from "solid-js";
import type { ParsedUrl } from "./path.ts";
import type { RouteEntry, RouteParams, Router } from "./stack.ts";

export const RouterContext = createContext<Router>();
export const RouteContext = createContext<Accessor<RouteEntry>>();
export const RouteDepthContext = createContext<number>(0);

export function useRouter(): Router {
  const router = useContext(RouterContext);
  if (!router) throw new Error("useRouter requires a RouterView");
  return router;
}

export function useRoute(): Accessor<RouteEntry> {
  const route = useContext(RouteContext);
  if (!route) throw new Error("useRoute requires an active route");
  return route;
}

export function useParams<T extends RouteParams = RouteParams>(): Accessor<T> {
  const route = useRoute();
  return () => route().params as T;
}

export function useSearchParams(): Accessor<ParsedUrl["query"]> {
  const route = useRoute();
  return () => route().location.query;
}
