import "../../src/quotes.tsx";
import { marketRunning, toggleMarket } from "../../src/state/quotes-provider.tsx";

if (marketRunning()) toggleMarket();
