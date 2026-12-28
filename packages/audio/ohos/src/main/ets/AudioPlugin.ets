import { media } from '@kit.MediaKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface AudioCommand {
  id?: string;
  url?: string;
  positionMs?: number;
  volume?: number;
  loop?: boolean;
}

export class AudioPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/audio';
  private players: Map<string, media.AVPlayer> = new Map();

  onDetach(): void {
    this.players.forEach((player: media.AVPlayer) => {
      player.release().catch(() => {});
    });
    this.players.clear();
  }

  async handleRequest(
    operation: string,
    payload: string,
    _context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    const req = payload.length > 0 ? (JSON.parse(payload) as AudioCommand) : {};
    const id = req.id ?? 'default';

    if (action === 'createPlayer' || action === 'load') {
      let player = this.players.get(id);
      if (player === undefined) {
        player = await media.createAVPlayer();
        this.players.set(id, player);
      }
      if (req.url !== undefined) {
        player.url = req.url;
        await player.prepare();
      }
      return JSON.stringify({ id: id });
    }
    const player = this.players.get(id);
    if (player === undefined) {
      return 'null';
    }
    if (action === 'play') {
      await player.play();
    } else if (action === 'pause') {
      await player.pause();
    } else if (action === 'stop') {
      await player.stop();
    } else if (action === 'seek' && req.positionMs !== undefined) {
      player.seek(req.positionMs);
    } else if (action === 'setVolume' && req.volume !== undefined) {
      player.setVolume(req.volume);
    } else if (action === 'setLoop' && req.loop !== undefined) {
      player.loop = req.loop;
    } else if (action === 'dispose') {
      await player.release();
      this.players.delete(id);
    }
    return 'null';
  }
}
