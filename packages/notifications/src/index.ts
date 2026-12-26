import { driver } from "./driver";
import type {
  ForegroundPresentationOptions,
  NotificationCategory,
  NotificationChannel,
  NotificationRequest,
  NotificationResponse,
  NotificationTrigger,
  PendingNotification,
} from "./types";
export type * from "./types";

function stripNulls<T extends object>(value: object): T {
  const out: Record<string, unknown> = {};
  for (const [key, entry] of Object.entries(value)) {
    if (entry !== null && entry !== undefined) {
      out[key] = entry;
    }
  }
  return out as T;
}

function toNativeRequest(request: NotificationRequest) {
  const { attachments, ...rest } = request;
  return attachments ? { ...rest, attachments: [...attachments] } : rest;
}

function fromNativeRequest(request: {
  id: string;
  title: string;
  subtitle?: string | null;
  body: string;
  channelId?: string | null;
  categoryId?: string | null;
  threadId?: string | null;
  badge?: number | null;
  sound?: string | null;
  data?: Record<string, string> | null;
  attachments?: readonly { path: string; scope?: "documents" | "applicationSupport" | "cache" | "temp" | null; id?: string | null }[] | null;
  interruptionLevel?: "passive" | "active" | "timeSensitive" | "critical" | null;
}): NotificationRequest {
  const base = stripNulls<NotificationRequest>(request);
  if (request.attachments != null) {
    return {
      ...base,
      attachments: request.attachments.map((item) => stripNulls(item)),
    };
  }
  return base;
}

function fromNativeTrigger(
  trigger:
    | { kind: "date"; atMs: number; exact?: boolean | null }
    | { kind: "interval"; everySeconds: number; repeats?: boolean | null }
    | {
        kind: "calendar";
        year?: number | null;
        month?: number | null;
        day?: number | null;
        weekday?: number | null;
        hour?: number | null;
        minute?: number | null;
        second?: number | null;
        repeats?: boolean | null;
        timeZone?: string | null;
      },
): NotificationTrigger {
  return stripNulls<NotificationTrigger>(trigger);
}

function fromNativeChannel(channel: {
  id: string;
  name: string;
  description?: string | null;
  importance: "min" | "low" | "default" | "high";
  sound?: string | null;
  vibration?: boolean | null;
  lights?: boolean | null;
  showBadge?: boolean | null;
}): NotificationChannel {
  return stripNulls<NotificationChannel>(channel);
}

function fromNativeResponse(response: {
  notificationId: string;
  actionId: string;
  userText?: string | null;
  data: Record<string, string>;
  receivedAtMs: number;
}): NotificationResponse {
  return stripNulls<NotificationResponse>(response);
}

function mapStream<In, Out>(stream: ReadableStream<In>, map: (value: In) => Out): ReadableStream<Out> {
  const reader = stream.getReader();
  return new ReadableStream<Out>({
    async pull(controller) {
      try {
        const step = await reader.read();
        if (step.done) {
          reader.releaseLock();
          controller.close();
        } else {
          controller.enqueue(map(step.value));
        }
      } catch (error) {
        reader.releaseLock();
        controller.error(error);
      }
    },
    async cancel(reason) {
      try {
        await reader.cancel(reason);
      } finally {
        reader.releaseLock();
      }
    },
  });
}

export const show = (request: NotificationRequest) => driver().show(toNativeRequest(request));
export const schedule = (request: NotificationRequest, trigger: NotificationTrigger) =>
  driver().schedule(toNativeRequest(request), trigger);
export const cancel = (id: string) => driver().cancel(id);
export const cancelAll = () => driver().cancelAll();
export const getPending = async (): Promise<PendingNotification[]> =>
  (await driver().getPending()).map((item) => ({
    id: item.id,
    title: item.title,
    body: item.body,
    trigger: fromNativeTrigger(item.trigger),
    data: item.data,
  }));
export const dismissDelivered = (id?: string) => driver().dismissDelivered(id ?? null);
export const createChannel = (channel: NotificationChannel) => driver().createChannel(channel);
export const deleteChannel = (id: string) => driver().deleteChannel(id);
export const listChannels = async (): Promise<NotificationChannel[]> =>
  (await driver().listChannels()).map(fromNativeChannel);
export const registerCategories = (categories: readonly NotificationCategory[]) =>
  driver().registerCategories(categories.map((category) => ({ ...category, actions: [...category.actions] })));
export const setBadgeCount = (count: number) => driver().setBadgeCount(count);
export const getBadgeCount = () => driver().getBadgeCount();
export const setForegroundPresentation = (options: ForegroundPresentationOptions) =>
  driver().setForegroundPresentation(options);
export const getInitialResponse = async (): Promise<NotificationResponse | null> => {
  const response = await driver().getInitialResponse();
  return response ? fromNativeResponse(response) : null;
};
export const watchResponses = (signal?: AbortSignal): ReadableStream<NotificationResponse> =>
  mapStream(driver().watchResponses(signal), fromNativeResponse);
export const watchForeground = (signal?: AbortSignal): ReadableStream<NotificationRequest> =>
  mapStream(driver().watchForeground(signal), fromNativeRequest);
export function onResponse(listener: (response: NotificationResponse) => void): () => void {
  const reader = watchResponses().getReader();
  void (async () => {
    try {
      for (;;) {
        const item = await reader.read();
        if (item.done) break;
        listener(item.value);
      }
    } catch (error) {
      console.error(error);
    } finally {
      reader.releaseLock();
    }
  })();
  return () => {
    void reader.cancel().catch(() => undefined);
  };
}
export const checkPermission = () => driver().checkPermission();
export const requestPermission = (
  options: { alert?: boolean; badge?: boolean; sound?: boolean; provisional?: boolean; criticalAlert?: boolean } = {},
) => driver().requestPermission(options);
