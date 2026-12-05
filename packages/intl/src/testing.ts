import { isIntlHostAvailable } from "@impasto/intl/native";

export function useTestIntl(): void {
  if (isIntlHostAvailable()) throw new Error("[intl:host-unavailable] Test configuration requires a headless host");
}
