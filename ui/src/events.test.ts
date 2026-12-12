import { describe, expect, test } from "vitest";
import { createEvents, type Listen } from "./events";
import { settle } from "./fakeCtx";

describe("EXF-UI-008 (écouteurs)", () => {
  test("exf_ui_008_listener_removed_before_its_registration_is_still_unlistened", async () => {
    let unlistened = 0;
    let release: (() => void) | undefined;
    const listen: Listen = () =>
      new Promise((resolve) => {
        release = () => resolve(() => (unlistened += 1));
      });
    const events = createEvents(listen);
    const off = events.on("auth://state", () => {});
    expect(events.count()).toBe(1);
    off();
    off();
    expect(events.count()).toBe(0);
    release?.();
    await settle();
    expect(unlistened).toBe(1);
  });

  test("exf_ui_008_handler_is_silent_after_removal_and_registered_waits_for_listen", async () => {
    const handlers: ((e: { payload: unknown }) => void)[] = [];
    const listen: Listen = <T>(_event: string, h: (e: { payload: T }) => void) => {
      handlers.push(h as (e: { payload: unknown }) => void);
      return Promise.resolve(() => {});
    };
    const events = createEvents(listen);
    const seen: unknown[] = [];
    const off = events.on<number>("app://notice", (n) => seen.push(n));
    await events.registered();
    handlers[0]?.({ payload: 1 });
    off();
    handlers[0]?.({ payload: 2 });
    expect(seen).toEqual([1]);
  });
});
