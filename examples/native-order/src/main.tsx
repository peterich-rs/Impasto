import { signal, cleanup, mount, Text, View, windowMetrics } from "impasto";
import { openStore, type OrderStore } from "@app/order";

function Orders() {
  const status = signal("Opening orders…");
  const abort = new AbortController();
  let store: OrderStore | undefined;

  cleanup(() => {
    abort.abort();
    store?.close();
  });

  void (async () => {
    const opened = await openStore();
    if (abort.signal.aborted) {
      opened.close();
      return;
    }
    store = opened;
    try {
      const orders = await opened.query();
      if (abort.signal.aborted) return;

      const reader = opened.watch(abort.signal).getReader();
      try {
        const { value, done } = await reader.read();
        if (!done && !abort.signal.aborted) {
          const message = `${orders.length} order · ${value.id} · ${value.totalCents}¢`;
          status.set(message);
          console.info(`native-order: ${message}`);
        }
      } finally {
        try {
          await reader.cancel();
        } finally {
          reader.releaseLock();
        }
      }
    } finally {
      opened.close();
      store = undefined;
    }
  })().catch((error: unknown) => {
    if (!abort.signal.aborted) {
      status.set(String(error));
      console.error(`native-order: ${String(error)}`);
    }
  });

  return (
    <View class="bg-white pl-6 pt-16" style={{ width: windowMetrics().width, height: windowMetrics().height }}>
      <Text style={{ color: "#161616", fontSize: 22 }}>{status()}</Text>
    </View>
  );
}

mount(Orders);
