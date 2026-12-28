import { geoLocationManager } from '@kit.LocationKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

export class GeolocatorPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/geolocator';

  async handleRequest(
    operation: string,
    _payload: string,
    _context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    if (action === 'service') {
      const enabled = geoLocationManager.isLocationEnabled();
      return JSON.stringify({ enabled: enabled });
    }
    if (action === 'last') {
      try {
        const loc = geoLocationManager.getLastLocation();
        return JSON.stringify(this.formatLocation(loc));
      } catch {
        return 'null';
      }
    }
    if (action === 'current') {
      const loc = await geoLocationManager.getCurrentLocation({
        priority: geoLocationManager.LocationRequestPriority.FIRST_FIX,
        scenario: geoLocationManager.LocationRequestScenario.UNSET,
        maxAccuracy: 0,
        timeoutMs: 10000,
      });
      return JSON.stringify(this.formatLocation(loc));
    }
    throw new Error('unsupported geolocator action: ' + action);
  }

  private formatLocation(loc: geoLocationManager.Location): Record<string, number> {
    return {
      latitude: loc.latitude,
      longitude: loc.longitude,
      altitude: loc.altitude,
      accuracy: loc.accuracy,
      speed: loc.speed,
      heading: loc.direction,
      timestampMs: loc.timeStamp,
    };
  }
}
