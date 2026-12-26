import type { PermissionStatus } from "@impasto/permissions";
import { installMock } from "./driver";
import type {
  ForegroundPresentationOptions,
  NotificationCategory,
  NotificationChannel,
  NotificationRequest,
  NotificationResponse,
  NotificationTrigger,
} from "./types";

function stripNulls<T extends object>(value: object): T {
  const out: Record<string, unknown> = {};
  for (const [key, entry] of Object.entries(value)) {
    if (entry !== null && entry !== undefined) {
      out[key] = entry;
    }
  }
  return out as T;
}

function events<T>() {
  const subscribers = new Map<ReadableStreamDefaultController<T>, () => void>();
  return {
    watch(signal?: AbortSignal) {
      let detach = () => {};
      return new ReadableStream<T>({
        start(controller) {
          if (signal?.aborted) {
            controller.error(signal.reason);
            return;
          }
          const abort = () => {
            detach();
            controller.error(signal?.reason);
          };
          detach = () => {
            subscribers.delete(controller);
            signal?.removeEventListener("abort", abort);
          };
          signal?.addEventListener("abort", abort, { once: true });
          subscribers.set(controller, detach);
        },
        cancel() {
          detach();
        },
      });
    },
    emit(item: T) {
      for (const controller of subscribers.keys()) controller.enqueue(item);
    },
    close() {
      for (const [controller, detach] of subscribers) {
        detach();
        controller.close();
      }
    },
  };
}

export function mockNotifications(
  options: { initialResponse?: NotificationResponse; permission?: PermissionStatus } = {},
) {
  let initial = options.initialResponse;
  let badge = 0;
  let categories: NotificationCategory[] = [];
  let foregroundPresentation: ForegroundPresentationOptions = { alert: true, sound: true, badge: true };
  let permission = options.permission ?? "granted";
  const responses = events<NotificationResponse>();
  const foreground = events<NotificationRequest & { attachments?: { path: string; scope?: "documents" | "applicationSupport" | "cache" | "temp"; id?: string }[] }>();
  const channels = new Map<string, NotificationChannel>();
  const pending = new Map<string, { request: NotificationRequest; trigger: NotificationTrigger }>();
  const history: NotificationRequest[] = [];
  const delivered = new Map<string, NotificationRequest>();
  const fire = (request: NotificationRequest) => {
    history.push(request);
    delivered.set(request.id, request);
  };
  const requirePermission = () => {
    if (!["granted", "limited", "provisional"].includes(permission)) {
      throw new Error("[notifications:permission-denied] Notification authorization is required");
    }
  };
  const normalizeRequest = (input: Parameters<Parameters<typeof installMock>[0]["show"]>[0]): NotificationRequest => {
    const base = stripNulls<NotificationRequest>(input);
    return input.attachments != null
      ? { ...base, attachments: input.attachments.map((item) => stripNulls(item)) }
      : base;
  };
  const normalizeTrigger = (input: Parameters<Parameters<typeof installMock>[0]["schedule"]>[1]): NotificationTrigger =>
    stripNulls<NotificationTrigger>(input);
  const restore = installMock({
    async show(request) {
      requirePermission();
      fire(normalizeRequest(request));
    },
    async schedule(request, trigger) {
      requirePermission();
      const normalized = normalizeRequest(request);
      pending.set(normalized.id, { request: normalized, trigger: normalizeTrigger(trigger) });
    },
    async cancel(id) {
      pending.delete(id);
    },
    async cancelAll() {
      pending.clear();
    },
    async getPending() {
      return [...pending.values()].map(({ request, trigger }) => ({
        id: request.id,
        title: request.title,
        body: request.body,
        trigger,
        data: request.data ?? {},
      }));
    },
    async dismissDelivered(id) {
      if (id == null) delivered.clear();
      else delivered.delete(id);
    },
    async createChannel(channel) {
      channels.set(channel.id, stripNulls<NotificationChannel>(channel));
    },
    async deleteChannel(id) {
      channels.delete(id);
    },
    async listChannels() {
      return [...channels.values()];
    },
    async registerCategories(next) {
      categories = next.map((category) => ({
        id: category.id,
        actions: category.actions.map((action) => stripNulls(action)),
      }));
    },
    async setBadgeCount(count) {
      badge = count;
    },
    async getBadgeCount() {
      return badge;
    },
    async setForegroundPresentation(next) {
      foregroundPresentation = next;
    },
    async getInitialResponse() {
      const value = initial ?? null;
      initial = undefined;
      return value;
    },
    checkPermission: async () => permission,
    requestPermission: async () => permission,
    watchResponses: responses.watch,
    watchForeground: foreground.watch,
  });
  return {
    history,
    channels,
    pending,
    delivered,
    get categories() {
      return categories;
    },
    get foregroundPresentation() {
      return foregroundPresentation;
    },
    setPermission(next: PermissionStatus) {
      permission = next;
    },
    fireScheduled(id: string) {
      const item = pending.get(id);
      if (!item) return;
      fire(item.request);
      if (item.trigger.kind === "date" || !item.trigger.repeats) pending.delete(id);
    },
    simulateNotificationResponse(value: NotificationResponse) {
      responses.emit(value);
    },
    simulateForegroundNotification(value: NotificationRequest) {
      const { attachments, ...rest } = value;
      foreground.emit(attachments ? { ...rest, attachments: [...attachments] } : rest);
    },
    restore() {
      responses.close();
      foreground.close();
      restore();
    },
  };
}
