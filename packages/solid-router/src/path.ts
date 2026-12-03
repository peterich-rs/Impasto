/** Route patterns use named segments and a trailing wildcard. */

export type ParsedUrl = Readonly<{
  pathname: string;
  search: string;
  hash: string;
  query: readonly (readonly [name: string, value: string])[];
  getAll(name: string): readonly string[];
}>;

function validEscapes(text: string): boolean {
  if (/%(?![0-9a-f]{2})/iu.test(text)) return false;
  const sequences = text.match(/(?:%[0-9a-f]{2})+/giu);
  if (!sequences) return true;
  const decoder = new TextDecoder("utf-8", { fatal: true });
  for (const sequence of sequences) {
    const bytes = new Uint8Array(sequence.length / 3);
    for (let index = 0; index < bytes.length; index += 1) {
      bytes[index] = Number.parseInt(sequence.slice(index * 3 + 1, index * 3 + 3), 16);
    }
    decoder.decode(bytes);
  }
  return true;
}

export function parseRouteUrl(input: string): ParsedUrl | null {
  const trimmed = input.trim();
  let pathname: string;
  let search: string;
  let hash: string;
  try {
    if (/^[A-Za-z][\w+.-]*:\/\//.test(trimmed)) {
      ({ pathname, search, hash } = new URL(trimmed));
    } else {
      const anchor = trimmed.indexOf("#");
      hash = anchor < 0 ? "" : trimmed.slice(anchor);
      const beforeHash = anchor < 0 ? trimmed : trimmed.slice(0, anchor);
      const query = beforeHash.indexOf("?");
      search = query < 0 ? "" : beforeHash.slice(query);
      pathname = query < 0 ? beforeHash : beforeHash.slice(0, query);
    }
    if (!pathname.startsWith("/")) pathname = `/${pathname}`;
    if (!validEscapes(pathname) || !validEscapes(search) || !validEscapes(hash)) return null;
    const query: [string, string][] = [];
    new URLSearchParams(search).forEach((value, name) => query.push([name, value]));
    return { pathname, search, hash, query, getAll: (name) =>
      query.filter(([key]) => key === name).map(([, value]) => value) };
  } catch {
    return null;
  }
}

export function routePath(url: string): string {
  return parseRouteUrl(url)?.pathname ?? "/";
}

export function matchPath(pattern: string, path: string): Record<string, string> | null {
  const parsed = parseRouteUrl(path);
  if (!parsed) return null;
  const tokens = pattern.split("/").filter(Boolean);
  const parts = parsed.pathname.split("/").filter(Boolean);
  const params: Record<string, string> = {};
  for (let index = 0; index < tokens.length; index += 1) {
    const token = tokens[index]!;
    if (token === "*") {
      if (index !== tokens.length - 1) return null;
      params["*"] = parts.slice(index).join("/");
      return params;
    }
    const part = parts[index];
    if (part === undefined) return null;
    if (token.startsWith(":")) {
      Object.defineProperty(params, token.slice(1), {
        value: decodeURIComponent(part), writable: true, enumerable: true, configurable: true,
      });
    } else if (token !== part) {
      return null;
    }
  }
  return tokens.length === parts.length ? params : null;
}

export function joinPaths(base: string, child: string): string {
  const cleanBase = `/${base.split("/").filter(Boolean).join("/")}`;
  const cleanChild = child.split("/").filter(Boolean).join("/");
  if (!cleanChild) return cleanBase;
  return cleanBase === "/" ? `/${cleanChild}` : `${cleanBase}/${cleanChild}`;
}

export type RouteTreeSegment<T> = Readonly<{
  def: T;
  pattern: string;
}>;

export type RouteTreeMatch<T> = Readonly<{
  chain: readonly RouteTreeSegment<T>[];
  params: Record<string, string>;
  pattern: string;
  location: ParsedUrl;
}>;

export function matchRouteTree<
  T extends {
    path: string;
    children?: readonly T[];
    component?: unknown;
    lazy?: unknown;
  },
>(defs: readonly T[], url: string): RouteTreeMatch<T> | null {
  const location = parseRouteUrl(url);
  if (!location) return null;

  function walk(
    list: readonly T[],
    prefix: string,
  ): {
    chain: RouteTreeSegment<T>[];
    params: Record<string, string>;
    pattern: string;
  } | null {
    for (const def of list) {
      const pattern = joinPaths(prefix, def.path);
      if (def.children && def.children.length > 0) {
        const nested = walk(def.children, pattern);
        if (nested) {
          return {
            chain: [{ def, pattern }, ...nested.chain],
            params: nested.params,
            pattern: nested.pattern,
          };
        }
        if (def.component === undefined && def.lazy === undefined) {
          continue;
        }
      }
      const params = matchPath(pattern, location!.pathname);
      if (params) {
        return { chain: [{ def, pattern }], params, pattern };
      }
    }
    return null;
  }

  const matched = walk(defs, "/");
  return matched ? { ...matched, location } : null;
}
