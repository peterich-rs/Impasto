import { webview } from '@kit.ArkWeb';
import { BuilderNode, FrameNode, UIContext } from '@kit.ArkUI';
import type {
  ImpastoOhosPlugin,
  ImpastoPluginHostContext,
  PlatformViewFactory,
  PlatformViewPlacement,
} from '@impasto/host';

interface WebViewParams {
  url: string;
  controller: webview.WebviewController;
}

@Builder
function buildArkWebNode(params: WebViewParams) {
  Web({ src: params.url, controller: params.controller })
    .width('100%')
    .height('100%')
    .javaScriptAccess(true)
    .domStorageAccess(true)
}

interface WebViewCommand {
  id?: string;
  url?: string;
  args?: Record<string, string>;
}

export class WebViewPlugin implements ImpastoOhosPlugin, PlatformViewFactory {
  readonly prefix: string = '@impasto/webview';
  readonly kind: string = 'webview';

  private controllers: Map<string, webview.WebviewController> = new Map();
  private initialUrls: Map<string, string> = new Map();
  private builderNodes: Map<string, BuilderNode<[WebViewParams]>> = new Map();

  onAttach(context: ImpastoPluginHostContext): void {
    context.registerPlatformViewFactory(this);
  }

  onDetach(): void {
    this.builderNodes.forEach((node: BuilderNode<[WebViewParams]>) => {
      node.dispose();
    });
    this.builderNodes.clear();
    this.controllers.clear();
    this.initialUrls.clear();
  }

  createNode(
    uiContext: UIContext,
    id: string,
    _placement: PlatformViewPlacement
  ): FrameNode | null {
    let controller = this.controllers.get(id);
    if (controller === undefined) {
      controller = new webview.WebviewController();
      this.controllers.set(id, controller);
    }
    const url = this.initialUrls.get(id) ?? 'about:blank';
    const builder = new BuilderNode<[WebViewParams]>(uiContext);
    builder.build(wrapBuilder(buildArkWebNode), { url: url, controller: controller });
    this.builderNodes.set(id, builder);
    return builder.getFrameNode();
  }

  disposeNode(id: string): void {
    const node = this.builderNodes.get(id);
    if (node !== undefined) {
      node.dispose();
      this.builderNodes.delete(id);
    }
  }

  async handleRequest(
    operation: string,
    payload: string,
    _context: ImpastoPluginHostContext
  ): Promise<string | null> {
    const action = operation.substring(this.prefix.length + 1);
    const req = payload.length > 0 ? (JSON.parse(payload) as WebViewCommand) : {};
    const id = req.id ?? 'default';

    if (action === 'create') {
      const controller = new webview.WebviewController();
      this.controllers.set(id, controller);
      if (req.url !== undefined) {
        this.initialUrls.set(id, req.url);
      }
      return JSON.stringify({ id: id });
    }

    const controller = this.controllers.get(id);
    if (controller === undefined) {
      return 'null';
    }
    if (action === 'loadUrl' && req.args?.url !== undefined) {
      controller.loadUrl(req.args.url);
    } else if (action === 'reload') {
      controller.refresh();
    } else if (action === 'goBack' && controller.accessBackward()) {
      controller.backward();
    } else if (action === 'goForward' && controller.accessForward()) {
      controller.forward();
    } else if (action === 'evaluateJavaScript' && req.args?.script !== undefined) {
      const result = await controller.runJavaScript(req.args.script);
      return JSON.stringify(result);
    } else if (action === 'dispose') {
      this.disposeNode(id);
      this.controllers.delete(id);
      this.initialUrls.delete(id);
    }
    return 'null';
  }
}
