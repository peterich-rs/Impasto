import { vibrator } from '@kit.SensorServiceKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface PatternPayload {
  timingsMs: number[];
  amplitudes?: number[];
}

export class HapticsPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/haptics';

  async handleRequest(
    operation: string,
    payload: string,
    _context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    if (action === 'isSupported') {
      return 'true';
    }
    if (action === 'cancel') {
      await vibrator.stopVibration();
      return 'null';
    }
    if (action === 'selection') {
      await this.triggerEffect('haptic.effect.soft', 10);
      return 'null';
    }
    if (action === 'impact') {
      const style = JSON.parse(payload) as string;
      const duration = style === 'heavy' ? 35 : style === 'medium' ? 22 : 12;
      const effectId = style === 'heavy' ? 'haptic.effect.hard' : 'haptic.effect.sharp';
      await this.triggerEffect(effectId, duration);
      return 'null';
    }
    if (action === 'notification') {
      await this.triggerEffect('haptic.effect.sharp', 25);
      return 'null';
    }
    if (action === 'vibrate') {
      const duration = Number(JSON.parse(payload));
      await vibrator.startVibration(
        { type: 'time', duration: Math.max(1, Math.round(duration)) },
        { id: 0, usage: 'touch' }
      );
      return 'null';
    }
    if (action === 'vibratePattern') {
      const pattern = JSON.parse(payload) as PatternPayload;
      const total = pattern.timingsMs.reduce((acc: number, v: number) => acc + v, 0);
      await vibrator.startVibration(
        { type: 'time', duration: Math.max(1, Math.min(total, 10000)) },
        { id: 0, usage: 'touch' }
      );
      return 'null';
    }
    throw new Error('unsupported haptics action: ' + action);
  }

  private async triggerEffect(effectId: string, fallbackMs: number): Promise<void> {
    try {
      const supported = await vibrator.isSupportEffect(effectId);
      if (supported) {
        await vibrator.startVibration(
          { type: 'preset', effectId: effectId, count: 1 },
          { id: 0, usage: 'touch' }
        );
        return;
      }
    } catch {
      // Fallback to timed pulse below.
    }
    await vibrator.startVibration(
      { type: 'time', duration: fallbackMs },
      { id: 0, usage: 'touch' }
    );
  }
}
