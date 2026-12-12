import { describe, expect, test } from "vitest";
import { fakeCtx } from "./fakeCtx";
import { mountShell } from "./shell";

const media = {
  matches: false,
  addEventListener: () => {},
  removeEventListener: () => {},
} as unknown as MediaQueryList;

describe("shell", () => {
  test("enf_i18n_001_language_switch_retranslates_the_shell", () => {
    const root = document.createElement("div");
    document.body.append(root);
    const { ctx } = fakeCtx({});
    const store = ctx.store;
    const shell = mountShell(root, ctx, media);
    expect(root.querySelector("nav a")?.textContent).toBe("Tableau de bord");
    const select = root.querySelector<HTMLSelectElement>("#pref-lang");
    if (select === null) throw new Error("sélecteur absent");
    select.value = "en";
    select.dispatchEvent(new Event("change"));
    expect(store.get().lang).toBe("en");
    expect(root.querySelector("nav a")?.textContent).toBe("Dashboard");
    expect(document.documentElement.lang).toBe("en");
    shell.dispose();
    expect(store.subscriberCount()).toBe(0);
    root.remove();
  });

  test("enf_thm_001_theme_choice_is_applied_to_the_document", () => {
    const root = document.createElement("div");
    const { ctx } = fakeCtx({});
    const store = ctx.store;
    const shell = mountShell(root, ctx, media);
    store.set((s) => ({ ...s, theme: "dark" }));
    expect(document.documentElement.dataset["theme"]).toBe("dark");
    shell.dispose();
  });

  test("enf_acc_005_controls_have_labels_and_skip_link_moves_focus", () => {
    const root = document.createElement("div");
    document.body.append(root);
    const { ctx } = fakeCtx({});
    const shell = mountShell(root, ctx, media);
    for (const s of root.querySelectorAll("select")) {
      expect(root.querySelector(`label[for="${s.id}"]`)?.textContent).not.toBe("");
    }
    root.querySelector<HTMLButtonElement>(".skip-link")?.click();
    expect(document.activeElement).toBe(shell.outlet);
    shell.dispose();
    root.remove();
  });
});
