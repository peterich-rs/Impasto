import { createMemo, createSignal, getOwner, onCleanup, type Accessor } from "solid-js";

export type FieldErrors<T> = Partial<Record<keyof T | string, string>>;
type Errors<T> = Partial<Record<keyof T | string, string | null>>;
type FocusTargets<T> = Partial<Record<keyof T | string, { focus(): void }>>;

type FieldBinding = {
  readonly value: string;
  readonly error?: string;
  onChange(next: string): void;
  onBlur(): void;
};

export type FieldMeta<V> = {
  readonly value: Accessor<V>;
  readonly error: Accessor<string | undefined>;
  readonly touched: Accessor<boolean>;
  readonly dirty: Accessor<boolean>;
  setValue(next: V): void;
  setTouched(touched?: boolean): void;
  bindField(format: (value: V) => string, parse: (text: string) => V): FieldBinding;
  bindField(this: FieldMeta<string>): FieldBinding;
};

export type FieldPath = readonly [string | number, ...(string | number)[]];
type PathValue<T, P extends readonly unknown[]> = P extends readonly [infer Key, ...infer Rest]
  ? Key extends keyof T ? PathValue<T[Key], Rest> : never
  : T;

export type FormController<T extends object> = {
  values: Accessor<T>;
  errors: Accessor<FieldErrors<T>>;
  isDirty: Accessor<boolean>;
  isValid: Accessor<boolean>;
  isSubmitting: Accessor<boolean>;
  validationError: Accessor<unknown>;
  field<K extends keyof T>(key: K): FieldMeta<T[K]>;
  field<const P extends FieldPath>(path: P): FieldMeta<PathValue<T, P>>;
  setField<K extends keyof T>(key: K, value: T[K]): void;
  reset(next?: Partial<T>): void;
  submit(onValid: (values: T) => void | Promise<void>, fields?: FocusTargets<T>): Promise<boolean>;
};

function clean<T>(result: Errors<T>): FieldErrors<T> {
  return Object.fromEntries(Object.entries(result)
    .filter(([, value]) => typeof value === "string" && value.length > 0)) as FieldErrors<T>;
}

function isPlainObject(value: object): boolean {
  const prototype = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}

function enumerableKeys(value: object): PropertyKey[] {
  return Reflect.ownKeys(value).filter(key => Object.prototype.propertyIsEnumerable.call(value, key));
}

function cloneValue<V>(value: V, copies = new WeakMap<object, object>()): V {
  if (value === null || typeof value !== "object") return value;
  const existing = copies.get(value);
  if (existing !== undefined) return existing as V;
  if (value instanceof Date) return new Date(value.getTime()) as V;
  if (value instanceof RegExp) {
    const copy = new RegExp(value.source, value.flags);
    copy.lastIndex = value.lastIndex;
    return copy as V;
  }
  if (value instanceof Map) {
    const copy = new Map();
    copies.set(value, copy);
    for (const [key, item] of value) copy.set(cloneValue(key, copies), cloneValue(item, copies));
    return copy as V;
  }
  if (value instanceof Set) {
    const copy = new Set();
    copies.set(value, copy);
    for (const item of value) copy.add(cloneValue(item, copies));
    return copy as V;
  }
  if (!Array.isArray(value) && !isPlainObject(value)) return value;
  const copy: object = Array.isArray(value) ? new Array(value.length) : Object.create(Object.getPrototypeOf(value));
  copies.set(value, copy);
  for (const key of enumerableKeys(value)) {
    Object.defineProperty(copy, key, {
      value: cloneValue((value as Record<PropertyKey, unknown>)[key], copies), enumerable: true, writable: true, configurable: true,
    });
  }
  return copy as V;
}

function deepEqual(a: unknown, b: unknown, seen = new WeakMap<object, WeakSet<object>>()): boolean {
  if (Object.is(a, b)) return true;
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") return false;
  let partners = seen.get(a);
  if (partners?.has(b)) return true;
  if (!partners) {
    partners = new WeakSet();
    seen.set(a, partners);
  }
  partners.add(b);
  if (a instanceof Date) return b instanceof Date && Object.is(a.getTime(), b.getTime());
  if (a instanceof RegExp) {
    return b instanceof RegExp && a.source === b.source && a.flags === b.flags && a.lastIndex === b.lastIndex;
  }
  if (a instanceof Map) {
    return b instanceof Map && a.size === b.size && deepEqual([...a], [...b], seen);
  }
  if (a instanceof Set) {
    return b instanceof Set && a.size === b.size && deepEqual([...a], [...b], seen);
  }
  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return false;
  } else if (!isPlainObject(a) || !isPlainObject(b)) {
    return false;
  }
  const left = enumerableKeys(a);
  const right = enumerableKeys(b);
  return left.length === right.length && left.every(key =>
    Object.prototype.propertyIsEnumerable.call(b, key) && deepEqual(
      (a as Record<PropertyKey, unknown>)[key], (b as Record<PropertyKey, unknown>)[key], seen,
    ));
}

function arrayIndex(array: readonly unknown[], key: PropertyKey): number {
  const index = typeof key === "symbol" ? NaN : Number(key);
  if (!Number.isSafeInteger(index) || index < 0 || index >= array.length || String(index) !== String(key)) {
    throw new RangeError("Field array paths require an in-bounds element index");
  }
  return index;
}

function property(record: unknown, key: PropertyKey): unknown {
  if (Array.isArray(record)) return record[arrayIndex(record, key)];
  return record !== null && typeof record === "object" && Object.hasOwn(record, key)
    ? (record as Record<PropertyKey, unknown>)[key]
    : undefined;
}

function update(record: unknown, path: readonly PropertyKey[], value: unknown): unknown {
  const [segment, ...rest] = path;
  if (segment === undefined) return value;
  const key = Array.isArray(record) ? arrayIndex(record, segment) : segment;
  if (record === null || typeof record !== "object" || !Object.hasOwn(record, key)) {
    throw new RangeError("Field path must exist in initial values");
  }
  const prior = property(record, key);
  const next = update(prior, rest, value);
  if (Object.is(prior, next)) return record;
  const copy = Array.isArray(record) ? record.slice() : { ...record };
  Object.defineProperty(copy, key, { value: next, writable: true, enumerable: true, configurable: true });
  return copy;
}

type InFlightSubmit = {
  readonly revision: number;
  readonly token: number;
  readonly promise: Promise<boolean>;
};

export function createForm<T extends object>(options: {
  initial: T;
  validate: (values: T) => Errors<T>;
  validateAsync?: (values: T) => Promise<Errors<T>>;
  debounceMs?: number;
}): FormController<T> {
  const initial = cloneValue(options.initial);
  const [baseline, setBaseline] = createSignal(cloneValue(initial));
  const [values, setValues] = createSignal(cloneValue(initial));
  const [errors, setErrors] = createSignal<FieldErrors<T>>(clean(options.validate(values())));
  const [touchedFields, setTouchedFields] = createSignal<ReadonlySet<string>>(new Set());
  const [validationError, setValidationError] = createSignal<unknown>();
  const [isSubmitting, setSubmitting] = createSignal(false);
  const isDirty = createMemo(() => !deepEqual(values(), baseline()));
  const isValid = createMemo(() => Object.keys(errors()).length === 0 && validationError() === undefined);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let revision = 0;
  let inFlight: InFlightSubmit | undefined;
  let submitToken = 0;

  function invalidate(): void {
    if (timer !== undefined) clearTimeout(timer);
    timer = undefined;
    revision += 1;
    setValidationError(undefined);
  }
  if (getOwner()) onCleanup(invalidate);

  async function validateAsync(next: T, sync: FieldErrors<T>, version: number): Promise<FieldErrors<T>> {
    try {
      const asyncErrors = options.validateAsync ? clean(await options.validateAsync(next)) : {};
      const merged = { ...asyncErrors, ...sync };
      if (version === revision) setErrors(merged);
      return merged;
    } catch (error) {
      if (version === revision) setValidationError(() => error);
      throw error;
    }
  }

  function write(next: T): void {
    invalidate();
    setValues(() => next);
    const sync = clean(options.validate(next));
    setErrors(sync);
    if (options.validateAsync) {
      const version = revision;
      timer = setTimeout(() => {
        timer = undefined;
        void validateAsync(next, sync, version).catch(() => {});
      }, options.debounceMs ?? 400);
    }
  }

  function focusFirst(found: FieldErrors<T>, fields?: FocusTargets<T>): boolean {
    const first = Object.keys(found)[0] as keyof T | undefined;
    if (first === undefined) return true;
    fields?.[first]?.focus();
    return false;
  }

  function field<V>(key: keyof T | FieldPath): FieldMeta<V> {
    const path: readonly PropertyKey[] = Array.isArray(key) ? key : [key as keyof T];
    const name = path.map(String).join(".");
    const read = (root: T) => path.reduce<unknown>(property, root) as V;
    const setValue = (value: V) => {
      const current = values();
      const next = update(current, path, value) as T;
      if (next !== current) write(next);
    };
    const setTouched = (active = true) => setTouchedFields((old) => {
      const next = new Set(old);
      if (active) next.add(name);
      else next.delete(name);
      return next;
    });
    return {
      value: () => read(values()),
      error: () => errors()[name],
      touched: () => touchedFields().has(name),
      dirty: () => !deepEqual(read(values()), read(baseline())),
      setValue,
      setTouched,
      bindField(format?: (value: V) => string, parse?: (text: string) => V) {
        return {
          get value() {
            const current = read(values());
            if (format) return format(current);
            if (typeof current !== "string") throw new TypeError("A non-text field requires format and parse");
            return current;
          },
          get error() { return errors()[name]; },
          onChange: (next) => setValue(parse ? parse(next) : next as V),
          onBlur: () => { setTouched(); },
        };
      },
    };
  }

  return {
    values,
    errors,
    isDirty,
    isValid,
    isSubmitting,
    validationError,
    field,
    setField(key, value) {
      if (!Object.is(values()[key], value)) write({ ...values(), [key]: value });
    },
    reset(next) {
      const value = cloneValue({ ...initial, ...next });
      inFlight = undefined;
      setSubmitting(false);
      setBaseline(() => cloneValue(value));
      setTouchedFields(new Set());
      write(value);
    },
    submit(onValid, fields) {
      if (inFlight?.revision === revision) return inFlight.promise;
      invalidate();
      const version = revision;
      const token = ++submitToken;
      const snapshot = values();
      const promise = Promise.resolve().then(async () => {
        if (version !== revision) return false;
        const sync = clean(options.validate(snapshot));
        if (version !== revision) return false;
        setErrors(sync);
        if (!focusFirst(sync, fields)) return false;
        const found = await validateAsync(snapshot, sync, version);
        if (version !== revision || !focusFirst(found, fields)) return false;
        await onValid(snapshot);
        return true;
      }).finally(() => {
        if (inFlight?.token === token) {
          inFlight = undefined;
          setSubmitting(false);
        }
      });
      inFlight = { revision: version, token, promise };
      setSubmitting(true);
      return promise;
    },
  };
}
