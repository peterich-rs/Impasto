import { createMemo } from "solid-js";


type Source = Record<string | symbol, unknown> | (() => Record<string, unknown>);

export function merge(...sources: Source[]): Record<string, unknown> {
  const present = sources.filter((source) => source != null);
  if (present.length === 1 && typeof present[0] !== "function") {
    return present[0] as Record<string, unknown>;
  }
  const resolved = present.map((source) =>
    typeof source === "function" ? createMemo(source) : source,
  );
  const read = (source: Source) => typeof source === "function" ? source() : source;
  return new Proxy(
    {},
    {
      get(_target, key) {
        for (let index = resolved.length - 1; index >= 0; index -= 1) {
          const source = read(resolved[index]!);
          if (source != null && key in source) {
            return (source as Record<string | symbol, unknown>)[key];
          }
        }
        return undefined;
      },
      has(_target, key) {
        return resolved.some((entry) => {
          const source = read(entry);
          return source != null && key in source;
        });
      },
      ownKeys() {
        const seen = new Set<string | symbol>();
        for (const entry of resolved) {
          const source = read(entry);
          if (source != null) {
            for (const key of Reflect.ownKeys(source)) seen.add(key);
          }
        }
        return [...seen];
      },
      getOwnPropertyDescriptor(_target, key) {
        for (let index = resolved.length - 1; index >= 0; index -= 1) {
          const source = read(resolved[index]!);
          if (source != null && key in source) {
            return { configurable: true, enumerable: true, writable: true, value: source[key as string] };
          }
        }
        return undefined;
      },
    },
  );
}

/** Split JSX props while forwarding reads to the original reactive getters. */
export function splitProps<T extends object, K extends keyof T>(
  props: T, keys: readonly K[],
): [Pick<T, K>, Omit<T, K>] {
  const selected = {};
  const remaining = {};
  const split = new Set<PropertyKey>(keys);
  for (const key of new Set([...Reflect.ownKeys(props), ...keys])) {
    Object.defineProperty(split.has(key) ? selected : remaining, key, {
      enumerable: true,
      get: () => props[key as keyof T],
    });
  }
  return [selected as Pick<T, K>, remaining as Omit<T, K>];
}
