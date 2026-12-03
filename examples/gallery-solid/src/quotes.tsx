import { enabled as hasDevtools } from "@impasto/devtools/native";
import { boot } from "@impasto/solid-renderer";
import { getInitialURL } from "@impasto/linking";
import { wireQuotes } from "./state/quotes-provider.tsx";
import { createAccount } from "./state/account.ts";
import { setAccount } from "./state/account-ref.ts";
import { loadSettings } from "./state/settings.ts";
import { loadWatchlist } from "./state/watchlist.ts";
import { App, initialPath } from "./app.tsx";

void loadSettings();
void loadWatchlist();
const { engine } = wireQuotes();
setAccount(createAccount(engine));
const bootGallery = () => boot(() => <App initial={initialPath(getInitialURL())} />);
if (hasDevtools()) {
  void import("@impasto/devtools").then(({ installDevtools }) => {
    installDevtools({ launcher: false });
  }).catch(error => { console.error(error); }).then(bootGallery);
} else {
  bootGallery();
}
