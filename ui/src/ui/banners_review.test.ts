import { expect, test } from "vitest";
import type { AppNotice } from "../ipc/generated/AppNotice";
import { translate } from "../i18n/i18n";
import { banners } from "./banners";

// ENF-RES-011 (revue, passe 2) : une heure illisible ne doit retirer que son propre
// bandeau, jamais GUARDS_BLIND (argent) ni les autres.
test("enf_res_011_unreadable_next_attempt_does_not_hide_guards_blind_banner", () => {
  const host = document.createElement("div");
  const t = (k: string, p?: Readonly<Record<string, string>>): string => translate("fr", k, p);
  const blind: AppNotice = { level: "error", code: "GUARDS_BLIND", messageKey: "notice.GUARDS_BLIND", params: { cause: "x" }, active: true };
  const bad: AppNotice = { level: "warn", code: "COLAB_RATE_LIMITED", messageKey: "notice.COLAB_RATE_LIMITED", params: { next_attempt: "bientôt" }, active: true };
  const view = banners(host, { notices: [blind], t, lang: "fr" });
  try {
    view.update({ notices: [blind, bad], t, lang: "fr" });
  } catch {
    // l'erreur peut être explicite ; ce qui compte : le bandeau GUARDS_BLIND reste
  }
  expect(host.querySelector('[data-code="GUARDS_BLIND"]')).not.toBeNull();
  const fresh = document.createElement("div");
  try {
    banners(fresh, { notices: [blind, bad], t, lang: "fr" });
  } catch {
    /* idem */
  }
  expect(fresh.querySelector('[data-code="GUARDS_BLIND"]'), "montage initial").not.toBeNull();
});
