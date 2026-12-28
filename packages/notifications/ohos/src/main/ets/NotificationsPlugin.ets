import { notificationManager } from '@kit.NotificationKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface NotificationSubmit {
  request: {
    id: string;
    title?: string;
    body?: string;
  };
}

export class NotificationsPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/notifications';
  private badgeCount: number = 0;

  async handleRequest(
    operation: string,
    payload: string,
    _context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    if (action === 'submit') {
      const data = JSON.parse(payload) as NotificationSubmit;
      const numericId = this.hashId(data.request.id);
      await notificationManager.publish({
        id: numericId,
        content: {
          notificationContentType: notificationManager.ContentType.NOTIFICATION_CONTENT_BASIC_TEXT,
          normal: {
            title: data.request.title ?? '',
            text: data.request.body ?? '',
          },
        },
      });
      return 'null';
    }
    if (action === 'cancel' || action === 'dismissDelivered') {
      const id = JSON.parse(payload) as string;
      await notificationManager.cancel(this.hashId(id));
      return 'null';
    }
    if (action === 'cancelAll') {
      await notificationManager.cancelAll();
      return 'null';
    }
    if (action === 'getPending' || action === 'listChannels') {
      return '[]';
    }
    if (action === 'setBadgeCount') {
      this.badgeCount = Number(JSON.parse(payload)) || 0;
      await notificationManager.setBadgeNumber(this.badgeCount);
      return 'null';
    }
    if (action === 'getBadgeCount') {
      return JSON.stringify(this.badgeCount);
    }
    if (action === 'getInitialResponse') {
      return 'null';
    }
    return 'null';
  }

  private hashId(id: string): number {
    let hash = 0;
    for (let i = 0; i < id.length; i++) {
      hash = ((hash << 5) - hash + id.charCodeAt(i)) | 0;
    }
    return Math.abs(hash) % 2_000_000_000;
  }
}
