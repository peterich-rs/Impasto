import { uniformTypeDescriptor as utd } from '@kit.ArkData';
import { systemShare } from '@kit.ShareKit';
import { fileUri } from '@kit.CoreFileKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface SharedFile {
  path: string;
  name: string;
  mimeType?: string;
}

interface SharePayload {
  text?: string;
  url?: string;
  title?: string;
  subject?: string;
  files?: SharedFile[];
}

export class SharePlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/share';

  async handleRequest(
    operation: string,
    payload: string,
    context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    if (action !== 'share') {
      throw new Error('unsupported share action: ' + action);
    }
    const req = JSON.parse(payload) as SharePayload;
    let data: systemShare.SharedData | null = null;
    if (req.files !== undefined && req.files.length > 0) {
      const first = req.files[0];
      data = new systemShare.SharedData({
        utd: utd.UniformDataType.FILE,
        uri: fileUri.getUriFromPath(first.path),
        title: req.title ?? first.name,
        content: req.text,
      });
      for (let i = 1; i < req.files.length; i++) {
        data.addRecord({
          utd: utd.UniformDataType.FILE,
          uri: fileUri.getUriFromPath(req.files[i].path),
          title: req.files[i].name,
        });
      }
    } else if (req.url !== undefined && req.url.length > 0) {
      data = new systemShare.SharedData({
        utd: utd.UniformDataType.HYPERLINK,
        content: req.url,
        title: req.title ?? req.subject,
        description: req.text,
      });
    } else {
      data = new systemShare.SharedData({
        utd: utd.UniformDataType.PLAIN_TEXT,
        content: req.text ?? '',
        title: req.title ?? req.subject,
      });
    }
    const controller = new systemShare.ShareController(data);
    await controller.show(context.abilityContext, {
      selectionMode: systemShare.SelectionMode.SINGLE,
      previewMode: systemShare.SharePreviewMode.DEFAULT,
    });
    return JSON.stringify({ status: 'shared' });
  }
}
