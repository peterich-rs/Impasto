import { bundleManager } from '@kit.AbilityKit';
import type { ImpastoOhosPlugin, ImpastoPluginHostContext } from '@impasto/host';

interface OpenUrlPayload {
  url: string;
}

export class LinkingPlugin implements ImpastoOhosPlugin {
  readonly prefix: string = '@impasto/linking';

  async handleRequest(
    operation: string,
    payload: string,
    context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    if (action === 'canOpen') {
      const url = JSON.parse(payload) as string;
      try {
        const supported = bundleManager.canOpenLink(url);
        return JSON.stringify(supported);
      } catch {
        return 'false';
      }
    }
    if (action === 'open') {
      const req = JSON.parse(payload) as OpenUrlPayload;
      await context.abilityContext.openLink(req.url, { appLinkingOnly: false });
      return 'true';
    }
    throw new Error('unsupported linking action: ' + action);
  }
}
