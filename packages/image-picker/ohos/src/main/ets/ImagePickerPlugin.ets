import { photoAccessHelper } from '@kit.MediaLibraryKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface PickOptions {
  maxCount?: number;
  mediaType?: string;
}

export class ImagePickerPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/image-picker';

  async handleRequest(
    operation: string,
    payload: string,
    _context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    const options = payload.length > 0 ? (JSON.parse(payload) as PickOptions) : {};
    if (action === 'pickImages' || action === 'pickMedia' || action === 'pickVideo') {
      const picker = new photoAccessHelper.PhotoViewPicker();
      const selectOpts = new photoAccessHelper.PhotoSelectOptions();
      selectOpts.MIMEType =
        action === 'pickVideo'
          ? photoAccessHelper.PhotoViewMIMETypes.VIDEO_TYPE
          : action === 'pickImages'
            ? photoAccessHelper.PhotoViewMIMETypes.IMAGE_TYPE
            : photoAccessHelper.PhotoViewMIMETypes.IMAGE_VIDEO_TYPE;
      selectOpts.maxSelectNumber = options.maxCount ?? 1;
      const result = await picker.select(selectOpts);
      const items = result.photoUris.map((uri: string) => ({
        path: uri,
        mimeType: action === 'pickVideo' ? 'video/mp4' : 'image/jpeg',
      }));
      return JSON.stringify(items);
    }
    throw new Error('unsupported image-picker action: ' + action);
  }
}
