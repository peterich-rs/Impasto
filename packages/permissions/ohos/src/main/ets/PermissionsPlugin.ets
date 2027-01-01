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

function lookupOhosPermission(name: string): Permissions | undefined {
  if (!Object.prototype.hasOwnProperty.call(OHOS_PERMISSION_MAP, name)) {
    return undefined;
  }
  return OHOS_PERMISSION_MAP[name];
}

function parseRequestNames(payload: string): string[] {
  const parsed: unknown = JSON.parse(payload);
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
    throw new Error('invalid permissions request payload: expected object with names array');
  }
  const names = (parsed as Record<string, unknown>)['names'];
  if (!Array.isArray(names) || !names.every((item): item is string => typeof item === 'string')) {
    throw new Error('invalid permissions request payload: names must be a string array');
  }
  return names;
}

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

    if (action === 'status' || action === 'check') {
      if (payload.length === 0) {
        throw new Error('invalid permission status payload: expected non-empty permission name');
      }
      const mapped = lookupOhosPermission(payload);
      if (mapped === undefined) {
        return 'denied';
      }
      const status = atManager.checkAccessTokenSync(tokenId, mapped);
      return status === abilityAccessCtrl.GrantStatus.PERMISSION_GRANTED ? 'granted' : 'denied';
    }

    if (action === 'request') {
      const names = parseRequestNames(payload);
      const statuses: string[] = names.map(() => 'denied');
      const ohosPerms: Permissions[] = [];
      for (const name of names) {
        const mapped = lookupOhosPermission(name);
        if (mapped !== undefined && !ohosPerms.includes(mapped)) {
          ohosPerms.push(mapped);
        }
      }
      if (ohosPerms.length > 0) {
        const result = await atManager.requestPermissionsFromUser(context.abilityContext, ohosPerms);
        for (let i = 0; i < names.length; i++) {
          const mapped = lookupOhosPermission(names[i]);
          if (mapped === undefined) {
            statuses[i] = 'denied';
            continue;
          }
          const idx = ohosPerms.indexOf(mapped);
          const granted =
            idx >= 0 &&
            idx < result.authResults.length &&
            result.authResults[idx] === abilityAccessCtrl.GrantStatus.PERMISSION_GRANTED;
          statuses[i] = granted ? 'granted' : 'denied';
        }
      }
      return JSON.stringify(statuses);
    }

    if (action === 'settings' || action === 'openSettings') {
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
