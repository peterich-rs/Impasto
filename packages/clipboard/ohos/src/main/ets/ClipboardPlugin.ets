import { pasteboard } from '@kit.BasicServicesKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface WireContent {
  text?: string | null;
  html?: string | null;
  uri?: string | null;
  imagePng?: string | null;
}

export class ClipboardPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/clipboard';

  async handleRequest(
    operation: string,
    payload: string,
    _context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    const board = pasteboard.getSystemPasteboard();

    if (action === 'read') {
      const data = await board.getData();
      const content: WireContent = {
        text: data.hasType(pasteboard.MIMETYPE_TEXT_PLAIN) ? data.getPrimaryText() : null,
        html: data.hasType(pasteboard.MIMETYPE_TEXT_HTML) ? data.getPrimaryHtml() : null,
        uri: data.hasType(pasteboard.MIMETYPE_TEXT_URI) ? data.getPrimaryUri() : null,
        imagePng: null,
      };
      return JSON.stringify(content);
    }

    if (action === 'write') {
      const wire = JSON.parse(payload) as WireContent;
      if (wire.html !== undefined && wire.html !== null) {
        const data = pasteboard.createData(pasteboard.MIMETYPE_TEXT_HTML, wire.html);
        await board.setData(data);
      } else if (wire.uri !== undefined && wire.uri !== null) {
        const data = pasteboard.createData(pasteboard.MIMETYPE_TEXT_URI, wire.uri);
        await board.setData(data);
      } else if (wire.text !== undefined && wire.text !== null) {
        const data = pasteboard.createData(pasteboard.MIMETYPE_TEXT_PLAIN, wire.text);
        await board.setData(data);
      }
      return 'null';
    }

    if (action === 'clear') {
      await board.clearData();
      return 'null';
    }

    if (action === 'availableFormats') {
      const formats: string[] = [];
      const data = await board.getData();
      if (data.hasType(pasteboard.MIMETYPE_TEXT_PLAIN)) {
        formats.push('text');
      }
      if (data.hasType(pasteboard.MIMETYPE_TEXT_HTML)) {
        formats.push('html');
      }
      if (data.hasType(pasteboard.MIMETYPE_TEXT_URI)) {
        formats.push('uri');
      }
      if (data.hasType(pasteboard.MIMETYPE_PIXELMAP)) {
        formats.push('image');
      }
      return JSON.stringify(formats);
    }

    if (action === 'hasStrings') {
      const has = await board.hasDataType(pasteboard.MIMETYPE_TEXT_PLAIN);
      return JSON.stringify(has);
    }
    if (action === 'hasHtml') {
      const has = await board.hasDataType(pasteboard.MIMETYPE_TEXT_HTML);
      return JSON.stringify(has);
    }
    if (action === 'hasImages') {
      const has = await board.hasDataType(pasteboard.MIMETYPE_PIXELMAP);
      return JSON.stringify(has);
    }

    throw new Error('unsupported clipboard action: ' + action);
  }
}
