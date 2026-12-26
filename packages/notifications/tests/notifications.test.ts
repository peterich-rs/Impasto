import { assert, test } from "impasto:test";
import {
  cancel,
  createChannel,
  deleteChannel,
  getBadgeCount,
  getInitialResponse,
  getPending,
  listChannels,
  schedule,
  setBadgeCount,
  setForegroundPresentation,
  watchForeground,
  watchResponses,
} from "../src/index";
import { mockNotifications } from "../src/testing";
import type { NotificationChannel, NotificationRequest, NotificationResponse } from "../src/types";

test("notifications consumes launch actions once and streams subsequent actions", async () => {
  const initial: NotificationResponse = { notificationId: "invite", actionId: "default", data: {}, receivedAtMs: 20 };
  const mock = mockNotifications({ initialResponse: initial });
  const responses = watchResponses().getReader();
  const foreground = watchForeground().getReader();
  try {
    assert.deepEqual(await getInitialResponse(), initial);
    assert.equal(await getInitialResponse(), null);
    const trigger = { kind: "interval" as const, everySeconds: 120 };
    await schedule({ id: "invite", title: "Invite", body: "A new invite" }, trigger);
    assert.equal((await getPending())[0]?.id, "invite");
    await cancel("invite");
    assert.deepEqual(await getPending(), []);

    const channel: NotificationChannel = { id: "alerts", name: "Alerts", importance: "high" };
    await createChannel(channel);
    assert.deepEqual(await listChannels(), [channel]);
    await deleteChannel("alerts");
    assert.deepEqual(await listChannels(), []);

    await setBadgeCount(3);
    assert.equal(await getBadgeCount(), 3);
    await setForegroundPresentation({ alert: true, sound: false, badge: true });
    assert.deepEqual(mock.foregroundPresentation, { alert: true, sound: false, badge: true });

    const action = { ...initial, actionId: "reply", userText: "Yes" };
    mock.simulateNotificationResponse(action);
    assert.deepEqual((await responses.read()).value, action);

    const incoming: NotificationRequest = { id: "fg-1", title: "Heads up", body: "Live update" };
    mock.simulateForegroundNotification(incoming);
    assert.deepEqual((await foreground.read()).value, incoming);
  } finally {
    await responses.cancel();
    await foreground.cancel();
    mock.restore();
  }
});
