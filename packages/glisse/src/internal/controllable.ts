import { signal } from "impasto";

/**
 * Manages controlled vs. uncontrolled component state without destructuring reactive props.
 * `controlled` must be a getter reading the reactive prop (`() => props.value`).
 */
export function useControllable<T>(
  controlled: () => T | undefined,
  defaultValue: T,
  onChange?: (value: T) => void,
): [() => T, (next: T) => void] {
  const own = signal<T>(defaultValue);

  const value = (): T => {
    const ext = controlled();
    return ext !== undefined ? ext : own();
  };

  const setValue = (next: T): void => {
    if (Object.is(value(), next)) return;
    if (controlled() === undefined) {
      own.set(next);
    }
    onChange?.(next);
  };

  return [value, setValue];
}
