import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

export class Plugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@plugins/template';

  async handleRequest(
    _operation: string,
    _payload: string,
    _context: ImpastoPluginHostContext
  ): Promise<string | null> {
    return 'null';
  }
}
