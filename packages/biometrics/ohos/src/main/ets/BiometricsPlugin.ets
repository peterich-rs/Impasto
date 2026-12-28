import { userAuth } from '@kit.UserAuthenticationKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface AuthPrompt {
  id: string;
  options?: {
    reason?: string;
    allowDeviceCredential?: boolean;
  };
}

export class BiometricsPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/biometrics';
  private activeAuth: userAuth.UserAuthInstance | null = null;

  async handleRequest(
    operation: string,
    payload: string,
    _context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    if (action === 'capabilities') {
      const types: string[] = [];
      let enrolled = false;
      for (const pair of [
        [userAuth.UserAuthType.FACE, 'face'],
        [userAuth.UserAuthType.FINGERPRINT, 'fingerprint'],
      ] as [userAuth.UserAuthType, string][]) {
        try {
          userAuth.getAvailableStatus(pair[0], userAuth.AuthTrustLevel.ATL2);
          types.push(pair[1]);
          enrolled = true;
        } catch {
          // Hardware or enrollment not available for this factor.
        }
      }
      return JSON.stringify({
        available: enrolled,
        enrolled: enrolled,
        types: types,
        deviceCredentialAvailable: true,
      });
    }
    if (action === 'cancel') {
      if (this.activeAuth !== null) {
        try {
          this.activeAuth.cancel();
        } catch {
          // Ignore already-completed auth cancel.
        }
        this.activeAuth = null;
      }
      return 'null';
    }
    if (action === 'authenticate') {
      const prompt = JSON.parse(payload) as AuthPrompt;
      const authTypes: userAuth.UserAuthType[] = [
        userAuth.UserAuthType.FACE,
        userAuth.UserAuthType.FINGERPRINT,
      ];
      if (prompt.options?.allowDeviceCredential) {
        authTypes.push(userAuth.UserAuthType.PIN);
      }
      const authParam: userAuth.AuthParam = {
        challenge: new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]),
        authType: authTypes,
        authTrustLevel: userAuth.AuthTrustLevel.ATL2,
      };
      const widgetParam: userAuth.WidgetParam = {
        title: prompt.options?.reason ?? 'Authenticate',
      };
      return await new Promise<string>((resolve) => {
        const instance = userAuth.getUserAuthInstance(authParam, widgetParam);
        this.activeAuth = instance;
        instance.on('result', {
          onResult: (res: userAuth.UserAuthResult) => {
            this.activeAuth = null;
            resolve(
              JSON.stringify({
                authenticated: res.result === userAuth.UserAuthResultCode.SUCCESS,
              })
            );
          },
        });
        instance.start();
      });
    }
    throw new Error('unsupported biometrics action: ' + action);
  }
}
