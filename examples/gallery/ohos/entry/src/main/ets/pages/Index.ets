import { IMPASTO_HOST_STORAGE_KEY, ImpastoHost, ImpastoView } from '@impasto/host';

@Entry
@Component
struct Index {
  private host: ImpastoHost | undefined = this.getUIContext()
    .getSharedLocalStorage()
    ?.get<ImpastoHost>(IMPASTO_HOST_STORAGE_KEY);

  onBackPress(): boolean {
    return this.host?.onBackPress() ?? false;
  }

  build() {
    Stack() {
      ImpastoView({ host: this.host })
        .width('100%')
        .height('100%')
    }
    .width('100%')
    .height('100%')
  }
}
