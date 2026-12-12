import { describe, expect, test } from "vitest";
import { appError, fakeCtx } from "./fakeCtx";
import { MARK_LOCAL, MARK_REMOTE, markAfterPaint, markRemoteWhenShown, type Frames } from "./perf";
import type { CatalogView } from "./ipc/generated/CatalogView";
import type { RuntimeListView } from "./ipc/generated/RuntimeListView";
import type { UsageSummary } from "./ipc/generated/UsageSummary";

/** Images pilotées à la main : `paint()` exécute les rappels d'image, puis
 * les tâches qu'ils ont programmées (comme le navigateur après peinture). */
function manualFrames(log: string[]): Frames & { paint(): void } {
  let frames: (() => void)[] = [];
  let tasks: (() => void)[] = [];
  return {
    requestAnimationFrame(cb) {
      frames.push(cb);
      return frames.length;
    },
    setTimeout(cb) {
      tasks.push(cb);
      return tasks.length;
    },
    paint() {
      const f = frames;
      frames = [];
      f.forEach((cb) => cb());
      log.push("paint");
      const t = tasks;
      tasks = [];
      t.forEach((cb) => cb());
    },
  };
}

const flush = (): Promise<void> => new Promise((r) => setTimeout(r, 0));

describe("ENF-PERF-001 (marques de démarrage)", () => {
  test("perf_local_mark_is_set_after_the_next_paint_not_before", async () => {
    const log: string[] = [];
    const frames = manualFrames(log);
    const marks = { mark: (n: string) => log.push(n) };
    const done = markAfterPaint(marks, frames, MARK_LOCAL);
    await flush();
    expect(log).toEqual([]);
    frames.paint();
    await done;
    expect(log).toEqual(["paint", MARK_LOCAL]);
  });

  test("perf_remote_mark_waits_for_catalog_runtimes_and_usage_then_unsubscribes", async () => {
    const log: string[] = [];
    const frames = manualFrames(log);
    const marks = { mark: (n: string) => log.push(n) };
    const { ctx } = fakeCtx({});
    const before = ctx.store.subscriberCount();
    const done = markRemoteWhenShown(ctx, marks, frames);
    expect(ctx.store.subscriberCount()).toBe(before + 1);
    const ok = <T,>(data: T) => ({ loading: false, data, error: null });
    ctx.store.set((s) => ({ ...s, catalog: ok({} as CatalogView), runtimes: ok({} as RuntimeListView) }));
    frames.paint();
    await flush();
    expect(log).not.toContain(MARK_REMOTE);
    ctx.store.set((s) => ({ ...s, usage: ok({} as UsageSummary) }));
    expect(ctx.store.subscriberCount()).toBe(before);
    frames.paint();
    await done;
    expect(log.filter((l) => l === MARK_REMOTE)).toEqual([MARK_REMOTE]);
  });

  test("perf_remote_mark_is_never_set_when_a_remote_load_fails", async () => {
    const log: string[] = [];
    const frames = manualFrames(log);
    const marks = { mark: (n: string) => log.push(n) };
    const { ctx } = fakeCtx({});
    void markRemoteWhenShown(ctx, marks, frames);
    const ok = <T,>(data: T) => ({ loading: false, data, error: null });
    ctx.store.set((s) => ({
      ...s,
      catalog: ok({} as CatalogView),
      usage: ok({} as UsageSummary),
      runtimes: {
        loading: false,
        data: null,
        error: appError("NOT_CONNECTED"),
      },
    }));
    frames.paint();
    await flush();
    expect(log).not.toContain(MARK_REMOTE);
  });

  test("perf_remote_mark_failure_rejects_instead_of_being_swallowed", async () => {
    const frames = manualFrames([]);
    const marks = {
      mark: () => {
        throw new Error("mark impossible");
      },
    };
    const { ctx } = fakeCtx({});
    const done = markRemoteWhenShown(ctx, marks, frames);
    const ok = <T,>(data: T) => ({ loading: false, data, error: null });
    ctx.store.set((s) => ({ ...s, catalog: ok({} as CatalogView), runtimes: ok({} as RuntimeListView), usage: ok({} as UsageSummary) }));
    frames.paint();
    await expect(done).rejects.toThrow("mark impossible");
  });
});
