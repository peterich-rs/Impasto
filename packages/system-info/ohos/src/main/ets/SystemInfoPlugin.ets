import { bundleManager } from '@kit.AbilityKit';
import { deviceInfo, power } from '@kit.BasicServicesKit';
import { statfs } from '@kit.CoreFileKit';
import { i18n } from '@kit.LocalizationKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

export class SystemInfoPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/system-info';

  async handleRequest(
    operation: string,
    _payload: string,
    context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    if (action === 'appInfo') {
      const info = await bundleManager.getBundleInfoForSelf(
        bundleManager.BundleFlag.GET_BUNDLE_INFO_WITH_APPLICATION
      );
      return JSON.stringify({
        appName: info.appInfo?.name ?? info.name,
        packageName: info.name,
        version: info.versionName,
        buildNumber: String(info.versionCode),
        installerStore: 'huawei',
        isDebug: info.appInfo?.debug ?? false,
      });
    }
    if (action === 'deviceInfo') {
      const locale = i18n.System.getSystemLocale();
      const tz = i18n.getTimeZone().getID();
      return JSON.stringify({
        platform: 'ohos',
        osVersion: deviceInfo.osFullName,
        osBuild: deviceInfo.displayVersion,
        sdkInt: deviceInfo.sdkApiVersion,
        model: deviceInfo.productModel,
        brand: deviceInfo.brand,
        manufacturer: deviceInfo.manufacture,
        architecture: deviceInfo.abiList,
        isPhysicalDevice: !deviceInfo.productModel.toLowerCase().includes('emulator'),
        processorCount: 8,
        totalMemoryBytes: 0,
        locale: locale,
        timeZone: tz,
      });
    }
    if (action === 'runtimeInfo') {
      const filesDir = context.abilityContext.filesDir;
      const freeDiskBytes = await statfs.getFreeSize(filesDir);
      const totalDiskBytes = await statfs.getTotalSize(filesDir);
      let isLowPowerMode = false;
      try {
        isLowPowerMode = power.getPowerMode() === power.DevicePowerMode.MODE_POWER_SAVE;
      } catch {
        isLowPowerMode = false;
      }
      return JSON.stringify({
        freeDiskBytes: freeDiskBytes,
        totalDiskBytes: totalDiskBytes,
        isLowPowerMode: isLowPowerMode,
      });
    }
    throw new Error('unsupported system-info action: ' + action);
  }
}
