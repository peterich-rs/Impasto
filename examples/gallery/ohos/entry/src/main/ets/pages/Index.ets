import {
  IMPASTO_SURFACE_STORAGE_KEY,
  IMPASTO_WINDOW_STORAGE_KEY,
  ImpastoSurface,
  ImpastoView,
  ImpastoWindow,
} from '@impasto/host';

@Entry
@Component
struct Index {
  private surface: ImpastoSurface | undefined = this.getUIContext()
    .getSharedLocalStorage()
    ?.get<ImpastoSurface>(IMPASTO_SURFACE_STORAGE_KEY);
  private impastoWindow: ImpastoWindow | undefined = this.getUIContext()
    .getSharedLocalStorage()
    ?.get<ImpastoWindow>(IMPASTO_WINDOW_STORAGE_KEY);

  onBackPress(): boolean {
    return this.impastoWindow?.onBackPress() ?? false;
  }

  build() {
    Stack() {
      ImpastoView({ surface: this.surface })
        .width('100%')
        .height('100%')
    }
    .width('100%')
    .height('100%')
  }
}
