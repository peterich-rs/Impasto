import { abilityAccessCtrl, bundleManager, Permissions } from '@kit.AbilityKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

const OHOS_PERMISSION_MAP: Record<string, Permissions> = {
  'camera': 'ohos.permission.CAMERA',
  'microphone': 'ohos.permission.MICROPHONE',
  'locationWhenInUse': 'ohos.permission.APPROXIMATELY_LOCATION',
  'locationAlways': 'ohos.permission.LOCATION_IN_BACKGROUND',
  'photos': 'ohos.permission.READ_IMAGEVIDEO',
  'contacts': 'ohos.permission.READ_CONTACTS',
  'calendarFullAccess': 'ohos.permission.READ_CALENDAR',
  'bluetooth': 'ohos.permission.ACCESS_BLUETOOTH',
};

export class PermissionsPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/permissions';

  async handleRequest(
    operation: string,
    payload: string,
    context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    const atManager = abilityAccessCtrl.createAtManager();
    const bundleInfo = await bundleManager.getBundleInfoForSelf(
      bundleManager.BundleFlag.GET_BUNDLE_INFO_WITH_APPLICATION
    );
    const tokenId = bundleInfo.appInfo.accessTokenId;

    if (action === 'check' || action === 'status') {
      const perms = JSON.parse(payload) as string[];
      const out: Record<string, string> = {};
      for (const name of perms) {
        const mapped = OHOS_PERMISSION_MAP[name];
        if (mapped === undefined) {
          out[name] = 'granted';
          continue;
        }
        const status = atManager.checkAccessTokenSync(tokenId, mapped);
        out[name] = status === abilityAccessCtrl.GrantStatus.PERMISSION_GRANTED ? 'granted' : 'denied';
      }
      return JSON.stringify(out);
    }

    if (action === 'request') {
      const perms = JSON.parse(payload) as string[];
      const ohosPerms: Permissions[] = [];
      for (const name of perms) {
        const mapped = OHOS_PERMISSION_MAP[name];
        if (mapped !== undefined) {
          ohosPerms.push(mapped);
        }
      }
      const out: Record<string, string> = {};
      if (ohosPerms.length > 0) {
        const result = await atManager.requestPermissionsFromUser(context.abilityContext, ohosPerms);
        for (let i = 0; i < perms.length; i++) {
          const name = perms[i];
          const mapped = OHOS_PERMISSION_MAP[name];
          if (mapped === undefined) {
            out[name] = 'granted';
            continue;
          }
          const idx = ohosPerms.indexOf(mapped);
          const granted = idx >= 0 && result.authResults[idx] === 0;
          out[name] = granted ? 'granted' : 'denied';
        }
      }
      return JSON.stringify(out);
    }

    if (action === 'openSettings') {
      await context.abilityContext.startAbility({
        bundleName: 'com.huawei.hmos.settings',
        abilityName: 'com.huawei.hmos.settings.MainAbility',
        uri: 'application_info_entry',
        parameters: { pushParams: bundleInfo.name },
      });
      return 'true';
    }

    throw new Error('unsupported permissions action: ' + action);
  }
}
