import { ImpastoAbility, ImpastoRuntime } from '@impasto/host';
import { registerGeneratedPlugins } from '../generated/GeneratedPluginRegistrant';

export default class EntryAbility extends ImpastoAbility {
  protected registerPlugins(runtime: ImpastoRuntime): void {
    registerGeneratedPlugins(runtime);
  }
}
