import { avSession } from '@kit.AVSessionKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface MetadataPayload {
  title?: string;
  artist?: string;
  album?: string;
  durationMs?: number;
}

export class MediaSessionPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/media-session';
  private session: avSession.AVSession | null = null;

  onDetach(): void {
    if (this.session !== null) {
      this.session.destroy().catch(() => {});
      this.session = null;
    }
  }

  async handleRequest(
    operation: string,
    payload: string,
    context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    if (this.session === null) {
      this.session = await avSession.createAVSession(
        context.abilityContext,
        'impasto_media',
        'audio'
      );
      await this.session.activate();
    }
    if (action === 'setMetadata') {
      const meta = JSON.parse(payload) as MetadataPayload;
      await this.session.setAVMetadata({
        assetId: 'impasto-0',
        title: meta.title ?? '',
        artist: meta.artist ?? '',
        album: meta.album ?? '',
        duration: meta.durationMs ?? 0,
      });
      return 'null';
    }
    return 'null';
  }
}
