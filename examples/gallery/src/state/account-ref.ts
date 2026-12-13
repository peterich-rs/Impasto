import { context } from "impasto";
import type { Account } from "./account.ts";

/** Reactive Account context provided at the app root, with module fallback for unit tests. */
export const AccountContext = context<Account | null>(null);

let ref: Account | null = null;
export function setAccount(next: Account): void {
  ref = next;
}
export function accountRef(): Account {
  const active = AccountContext() ?? ref;
  if (active === null) {
    throw new Error("account not wired");
  }
  return active;
}
