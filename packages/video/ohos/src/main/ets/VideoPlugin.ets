import { media } from '@kit.MediaKit';
import { image } from '@kit.ImageKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface VideoCommand {
  id?: string;
  texture?: string;
  url?: string;
  positionMs?: number;
  volume?: number;
  loop?: boolean;
}

interface VideoSlot {
  player: media.AVPlayer;
  receiver: image.ImageReceiver;
  textureName: string;
}

export class VideoPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/video';
  private slots: Map<string, VideoSlot> = new Map();

  onDetach(): void {
    this.slots.forEach((slot: VideoSlot) => {
      slot.player.release().catch(() => {});
      slot.receiver.release().catch(() => {});
    });
    this.slots.clear();
  }

  async handleRequest(
    operation: string,
    payload: string,
    context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    const req = payload.length > 0 ? (JSON.parse(payload) as VideoCommand) : {};
    const id = req.id ?? 'default';

    if (action === 'createPlayer' || action === 'load') {
      const textureName = req.texture ?? ('video_' + id);
      let slot = this.slots.get(id);
      if (slot === undefined) {
        const player = await media.createAVPlayer();
        const receiver = image.createImageReceiver(
          { width: 1280, height: 720 },
          image.ImageFormat.JPEG,
          4
        );
        const surfaceId = await receiver.getReceivingSurfaceId();
        receiver.on('imageArrival', () => {
          receiver
            .readNextImage()
            .then(async (img: image.Image) => {
              try {
                const comp = await img.getComponent(image.ComponentType.JPEG);
                if (comp !== undefined && comp.byteBuffer !== undefined) {
                  context.publishExternalTexture(
                    textureName,
                    img.size.width,
                    img.size.height,
                    comp.byteBuffer
                  );
                }
              } finally {
                await img.release();
              }
            })
            .catch(() => {});
        });
        player.surfaceId = surfaceId;
        slot = { player: player, receiver: receiver, textureName: textureName };
        this.slots.set(id, slot);
      }
      if (req.url !== undefined) {
        slot.player.url = req.url;
        await slot.player.prepare();
      }
      return JSON.stringify({ id: id, texture: slot.textureName });
    }

    const slot = this.slots.get(id);
    if (slot === undefined) {
      return 'null';
    }
    if (action === 'play') {
      await slot.player.play();
    } else if (action === 'pause') {
      await slot.player.pause();
    } else if (action === 'stop') {
      await slot.player.stop();
    } else if (action === 'seek' && req.positionMs !== undefined) {
      slot.player.seek(req.positionMs);
    } else if (action === 'setVolume' && req.volume !== undefined) {
      slot.player.setVolume(req.volume);
    } else if (action === 'setLoop' && req.loop !== undefined) {
      slot.player.loop = req.loop;
    } else if (action === 'dispose') {
      context.publishExternalTexture(slot.textureName, 0, 0, null);
      await slot.player.release();
      await slot.receiver.release();
      this.slots.delete(id);
    }
    return 'null';
  }
}
