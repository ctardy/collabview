import { describe, expect, test } from "vitest";
import { createStore, select } from "./store";

describe("store", () => {
  test("store_state_is_immutable_and_replaced_on_update", () => {
    const store = createStore({ n: 1 });
    const before = store.get();
    store.set((s) => ({ ...s, n: 2 }));
    expect(before.n).toBe(1);
    expect(store.get().n).toBe(2);
    expect(Object.isFrozen(store.get())).toBe(true);
  });

  test("store_selector_fires_only_on_change_and_unsubscribes", () => {
    const store = createStore({ a: 1, b: 1 });
    const seen: number[] = [];
    const stop = select(store, (s) => s.a, (a) => seen.push(a));
    store.set((s) => ({ ...s, b: 2 }));
    store.set((s) => ({ ...s, a: 3 }));
    stop();
    store.set((s) => ({ ...s, a: 4 }));
    expect(seen).toEqual([1, 3]);
    expect(store.subscriberCount()).toBe(0);
  });
});
