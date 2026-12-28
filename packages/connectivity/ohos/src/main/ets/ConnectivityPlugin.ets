import { connection } from '@kit.NetworkKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

export class ConnectivityPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/connectivity';
  private netCon: connection.NetConnection | null = null;

  onAttach(context: ImpastoPluginHostContext): void {
    try {
      this.netCon = connection.createNetConnection();
      const emitCurrent = (): void => {
        this.queryStatus()
          .then((stateJson: string) => {
            context.emitEvent('@impasto/connectivity/status', stateJson);
          })
          .catch(() => {});
      };
      this.netCon.register(() => {});
      this.netCon.on('netAvailable', emitCurrent);
      this.netCon.on('netLost', emitCurrent);
      this.netCon.on('netCapabilitiesChange', emitCurrent);
    } catch {
      this.netCon = null;
    }
  }

  onDetach(): void {
    if (this.netCon !== null) {
      try {
        this.netCon.unregister(() => {});
      } catch {
        // Ignore teardown errors.
      }
      this.netCon = null;
    }
  }

  async handleRequest(
    operation: string,
    _payload: string,
    _context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    if (action === 'status') {
      return await this.queryStatus();
    }
    throw new Error('unsupported connectivity action: ' + action);
  }

  private async queryStatus(): Promise<string> {
    try {
      const handle = await connection.getDefaultNet();
      if (handle.netId === 0) {
        return JSON.stringify({
          types: ['none'],
          isConnected: false,
          isExpensive: false,
          isConstrained: false,
        });
      }
      const caps = await connection.getNetCapabilities(handle);
      const types: string[] = [];
      let isExpensive = false;
      for (const bearer of caps.bearerTypes) {
        if (bearer === connection.NetBearType.BEARER_WIFI) {
          types.push('wifi');
        } else if (bearer === connection.NetBearType.BEARER_CELLULAR) {
          types.push('cellular');
          isExpensive = true;
        } else if (bearer === connection.NetBearType.BEARER_ETHERNET) {
          types.push('ethernet');
        } else if (bearer === connection.NetBearType.BEARER_VPN) {
          types.push('vpn');
        } else {
          types.push('other');
        }
      }
      if (types.length === 0) {
        types.push('other');
      }
      return JSON.stringify({
        types: types,
        isConnected: true,
        isExpensive: isExpensive,
        isConstrained: false,
      });
    } catch {
      return JSON.stringify({
        types: ['none'],
        isConnected: false,
        isExpensive: false,
        isConstrained: false,
      });
    }
  }
}
