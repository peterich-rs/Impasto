import { ImpastoAbility } from '@impasto/host';
import { registerGeneratedPlugins } from '../generated/GeneratedPluginRegistrant';

export default class EntryAbility extends ImpastoAbility {
  protected registerPlugins(): void {
    registerGeneratedPlugins();
  }
}
