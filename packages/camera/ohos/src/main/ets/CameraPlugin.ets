import { camera } from '@kit.CameraKit';
import { image } from '@kit.ImageKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface CameraCommand {
  id?: string;
  texture?: string;
  facing?: string;
  value?: number | string;
}

interface CameraSlot {
  session: camera.PhotoSession;
  input: camera.CameraInput;
  preview: camera.PreviewOutput;
  receiver: image.ImageReceiver;
  textureName: string;
}

export class CameraPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/camera';
  private slots: Map<string, CameraSlot> = new Map();

  onDetach(): void {
    this.slots.forEach((slot: CameraSlot) => {
      this.teardownSlot(slot).catch(() => {});
    });
    this.slots.clear();
  }

  async handleRequest(
    operation: string,
    payload: string,
    context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    const req = payload.length > 0 ? (JSON.parse(payload) as CameraCommand) : {};
    const id = req.id ?? 'default';

    if (action === 'open' || action === 'openCamera') {
      const manager = camera.getCameraManager(context.abilityContext);
      const cameras = manager.getSupportedCameras();
      if (cameras.length === 0) {
        throw new Error('no camera device available');
      }
      const wantFront = req.facing === 'front';
      const chosen =
        cameras.find((dev: camera.CameraDevice) =>
          wantFront
            ? dev.cameraPosition === camera.CameraPosition.CAMERA_POSITION_FRONT
            : dev.cameraPosition === camera.CameraPosition.CAMERA_POSITION_BACK
        ) ?? cameras[0];

      const cap = manager.getSupportedOutputCapability(chosen, camera.SceneMode.NORMAL_PHOTO);
      const profile = cap.previewProfiles[0];
      const textureName = req.texture ?? ('camera_' + id);
      const receiver = image.createImageReceiver(profile.size, image.ImageFormat.JPEG, 4);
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

      const input = manager.createCameraInput(chosen);
      await input.open();
      const preview = manager.createPreviewOutput(profile, surfaceId);
      const session = manager.createSession(camera.SceneMode.NORMAL_PHOTO) as camera.PhotoSession;
      session.beginConfig();
      session.addInput(input);
      session.addOutput(preview);
      await session.commitConfig();
      await session.start();

      this.slots.set(id, {
        session: session,
        input: input,
        preview: preview,
        receiver: receiver,
        textureName: textureName,
      });
      return JSON.stringify({
        id: id,
        texture: textureName,
        width: profile.size.width,
        height: profile.size.height,
      });
    }

    const slot = this.slots.get(id);
    if (slot === undefined) {
      return 'null';
    }
    if (action === 'zoom' && typeof req.value === 'number') {
      slot.session.setZoomRatio(req.value);
    } else if (action === 'close' || action === 'dispose') {
      context.publishExternalTexture(slot.textureName, 0, 0, null);
      await this.teardownSlot(slot);
      this.slots.delete(id);
    }
    return 'null';
  }

  private async teardownSlot(slot: CameraSlot): Promise<void> {
    await slot.session.stop();
    await slot.session.release();
    await slot.preview.release();
    await slot.input.close();
    await slot.receiver.release();
  }
}
