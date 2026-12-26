import type { PermissionStatus } from "@impasto/permissions";
import type {
  ForegroundPresentationOptions,
  NotificationCategory,
  NotificationChannel,
  NotificationRequest,
  NotificationResponse,
  NotificationTrigger,
  PendingNotification,
} from "./types";

export interface NotificationPermissionRequest {
  alert?: boolean;
  badge?: boolean;
  sound?: boolean;
  provisional?: boolean;
  criticalAlert?: boolean;
}

export const isNotificationsHostAvailable = () => false;
function unavailable(): never {
  throw new Error("[notifications:host-unavailable] Notifications require a native host");
}
export async function show(_request: NotificationRequest): Promise<void> { return unavailable(); }
export async function schedule(_request: NotificationRequest, _trigger: NotificationTrigger): Promise<void> { return unavailable(); }
export async function cancel(_id: string): Promise<void> { return unavailable(); }
export async function cancelAll(): Promise<void> { return unavailable(); }
export async function getPending(): Promise<PendingNotification[]> { return unavailable(); }
export async function dismissDelivered(_id?: string | null): Promise<void> { return unavailable(); }
export async function createChannel(_channel: NotificationChannel): Promise<void> { return unavailable(); }
export async function deleteChannel(_id: string): Promise<void> { return unavailable(); }
export async function listChannels(): Promise<NotificationChannel[]> { return unavailable(); }
export async function registerCategories(_categories: NotificationCategory[]): Promise<void> { return unavailable(); }
export async function setBadgeCount(_count: number): Promise<void> { return unavailable(); }
export async function getBadgeCount(): Promise<number> { return unavailable(); }
export async function setForegroundPresentation(_options: ForegroundPresentationOptions): Promise<void> { return unavailable(); }
export async function getInitialResponse(): Promise<NotificationResponse | null> { return unavailable(); }
export async function checkPermission(): Promise<PermissionStatus> { return "denied"; }
export async function requestPermission(_options?: NotificationPermissionRequest | null): Promise<PermissionStatus> { return "denied"; }
export function watchResponses(_signal?: AbortSignal): ReadableStream<NotificationResponse> { return unavailable(); }
export function watchForeground(_signal?: AbortSignal): ReadableStream<NotificationRequest> { return unavailable(); }
