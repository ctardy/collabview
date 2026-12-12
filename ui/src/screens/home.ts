// Tableau de bord (08 §2, jalon 2) : abonnement, consommation estimée du
// jour et plafond configuré, solde saisi (en mémoire au jalon 2). Le coût
// porte toujours « estimé » et la source du taux (EXF-CST-001).
import type { Component } from "../component";
import { loadCatalog, loadRuntimes, loadUsage } from "../data";
import { formatDateTime, formatNumber } from "../i18n/format";
import { IpcError } from "../ipc/ipc";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { select } from "../store";
import { ageBlock, cuText, estimateText } from "../ui/cost";
import { el } from "../ui/dom";
import { errorView } from "../ui/errorView";
import { bindZone, pair, run, screenParts } from "./common";

export function homeScreen(ctx: Ctx): Component<RouteProps> {
  return (parent) => {
    const s = screenParts(parent, ctx, "screen.home.title", "home");
    const { d, root } = s;
    const subscription = el("div");
    const usage = el("div");
    const balanceForm = el("form", { className: "balance-form", attrs: { novalidate: "" } });
    root.append(subscription, usage, balanceForm);

    bindZone(ctx, subscription, d, "catalog", {
      labelKey: "home.subscription",
      emptyKey: "home.subscription.empty",
      isEmpty: () => false,
      onRetry: () => run(loadCatalog(ctx, true)),
      render: (c, zd) => [
        el("h2", { text: ctx.t("home.subscription") }),
        el("dl", {}, pair(ctx.t("home.subscription.tier"), c.subscription)),
        ageBlock(ctx, c.fetched_at, c.stale, zd),
      ],
    });

    bindZone(ctx, usage, d, "usage", {
      labelKey: "home.usage",
      emptyKey: "home.usage.empty",
      isEmpty: () => false,
      onRetry: () => run(loadUsage(ctx)),
      render: (u) => {
        const lang = ctx.store.get().lang;
        const rows = [
          ...pair(ctx.t("home.usage.today"), estimateText(ctx, u.consumed, u.rate_sources)),
          ...pair(ctx.t("home.usage.cap"), ctx.t("cost.cu", { value: formatNumber(u.daily_cap_cu, lang) })),
        ];
        const b = u.balance;
        if (b === null) {
          rows.push(...pair(ctx.t("home.balance"), ctx.t("home.balance.none")));
        } else {
          rows.push(
            ...pair(
              ctx.t("home.balance"),
              ctx.t("home.balance.entered", {
                value: formatNumber(b.entered_cu, lang),
                when: formatDateTime(new Date(b.entered_at), lang),
              }),
            ),
            ...pair(ctx.t("home.balance.consumed"), estimateText(ctx, b.consumed, u.rate_sources)),
            ...pair(ctx.t("home.balance.remaining"), cuText(ctx, b.remaining_cu, false)),
          );
        }
        return [el("h2", { text: ctx.t("home.usage") }), el("dl", {}, rows)];
      },
    });

    // Saisie du solde lu dans Colab (en mémoire au jalon 2) ; Rust valide
    // l'entrée (EXF-IPC-001), l'interface refuse seulement un champ vide.
    const status = el("div", { className: "form-status", attrs: { "aria-live": "polite" } });
    let statusDispose = (): void => {};
    d.add(() => statusDispose());
    const showError = (key: string | null, e: IpcError | null): void => {
      statusDispose();
      statusDispose = () => {};
      status.replaceChildren();
      if (key !== null) status.append(el("p", { text: ctx.t(key) }));
      if (e !== null) {
        const v = errorView(status, { error: e.appError, t: ctx.t, has: ctx.has, clipboard: ctx.clipboard });
        statusDispose = () => v.dispose();
      }
    };
    d.add(
      select(ctx.store, (st) => st.lang, () => {
        // Libellés redessinés à chaque langue ; la saisie en cours est gardée.
        const typed = balanceForm.querySelector<HTMLInputElement>("#balance-cu")?.value ?? "";
        const input = el("input", {
          attrs: { id: "balance-cu", type: "number", min: "0", step: "any", inputmode: "decimal" },
        });
        input.value = typed;
        balanceForm.replaceChildren(
          el("h2", { text: ctx.t("home.balance.record") }),
          el("label", { text: ctx.t("home.balance.label"), attrs: { for: "balance-cu" } }),
          input,
          el("button", { text: ctx.t("home.balance.save"), attrs: { type: "submit" } }),
          status,
        );
      }),
    );
    d.listen(balanceForm, "submit", (ev) => {
      ev.preventDefault();
      const input = balanceForm.querySelector<HTMLInputElement>("#balance-cu");
      if (input === null) throw new Error("champ du solde absent");
      if (input.value.trim() === "" || !Number.isFinite(input.valueAsNumber)) {
        showError("home.balance.invalid", null);
        return;
      }
      run(
        ctx.api("usage_record_balance", { balance_cu: input.valueAsNumber }).then(
          () => {
            showError("home.balance.saved", null);
            return loadUsage(ctx);
          },
          (e: unknown) => {
            if (!(e instanceof IpcError)) throw e;
            showError(null, e);
          },
        ),
      );
    });

    run(loadCatalog(ctx, false));
    run(loadRuntimes(ctx));
    return s.mounted();
  };
}
