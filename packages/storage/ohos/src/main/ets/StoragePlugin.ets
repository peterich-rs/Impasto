import { asset } from '@kit.AssetStoreKit';
import { util } from '@kit.ArkTS';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface SecurePayload {
  service?: string;
  key?: string;
  value?: string;
}

export class StoragePlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/storage';
  private readonly encoder: util.TextEncoder = new util.TextEncoder();
  private readonly decoder: util.TextDecoder = util.TextDecoder.create('utf-8');

  async handleRequest(
    operation: string,
    payload: string,
    _context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    const req: SecurePayload = payload.length > 0 ? (JSON.parse(payload) as SecurePayload) : {};
    const alias = (req.service ?? 'impasto') + ':' + (req.key ?? '');

    if (action === 'secureGet') {
      const query: asset.AssetMap = new Map();
      query.set(asset.Tag.ALIAS, this.encoder.encodeInto(alias));
      query.set(asset.Tag.RETURN_TYPE, asset.ReturnType.ALL);
      try {
        const list = await asset.query(query);
        if (list.length === 0) {
          return 'null';
        }
        const secret = list[0].get(asset.Tag.SECRET) as Uint8Array | undefined;
        if (secret === undefined) {
          return 'null';
        }
        return JSON.stringify(this.decoder.decodeToString(secret));
      } catch {
        return 'null';
      }
    }

    if (action === 'secureSet') {
      const attr: asset.AssetMap = new Map();
      attr.set(asset.Tag.ALIAS, this.encoder.encodeInto(alias));
      attr.set(asset.Tag.SECRET, this.encoder.encodeInto(req.value ?? ''));
      attr.set(asset.Tag.ACCESSIBILITY, asset.Accessibility.DEVICE_FIRST_UNLOCKED);
      attr.set(asset.Tag.CONFLICT_RESOLUTION, asset.ConflictResolution.OVERWRITE);
      await asset.add(attr);
      return 'null';
    }

    if (action === 'secureDelete') {
      const query: asset.AssetMap = new Map();
      query.set(asset.Tag.ALIAS, this.encoder.encodeInto(alias));
      try {
        await asset.remove(query);
      } catch {
        // Treat missing asset as already deleted.
      }
      return 'null';
    }

    if (action === 'secureHas') {
      const query: asset.AssetMap = new Map();
      query.set(asset.Tag.ALIAS, this.encoder.encodeInto(alias));
      try {
        const list = await asset.query(query);
        return JSON.stringify(list.length > 0);
      } catch {
        return 'false';
      }
    }

    return 'null';
  }
}
