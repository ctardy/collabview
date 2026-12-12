// GPU (08 §2, EXF-RTM-001) : types de runtime avec `variant`,
// `accelerator`, `shape`, éligibilité et coût estimé en CU/h (« estimé » et
// source du taux, EXF-CST-001). Un type non éligible est visible mais non
// sélectionnable, avec la raison « non éligible pour ce compte ». Jalon 3 :
// « créer » lance `runtime_create` avec le type choisi ; les confirmations
// (type cher, taux inconnu, réutilisation…) sont des boîtes natives
// ouvertes par Rust (ENF-SEC-008) ; le résultat est annoncé (`aria-live`).
import type { Component } from "../component";
import { loadCatalog, loadRuntimes } from "../data";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { ageBlock, rateText } from "../ui/cost";
import { el } from "../ui/dom";
import { actionStatus, bindZone, button, run, screenParts } from "./common";

export function gpuScreen(ctx: Ctx): Component<RouteProps> {
  return (parent) => {
    const s = screenParts(parent, ctx, "screen.gpu.title", "gpu");
    const { d, root } = s;
    const host = el("div");
    root.append(host);
    const refresh = (): void => run(loadCatalog(ctx, true));
    // Choix gardé d'un rendu à l'autre de la zone (nouvelle lecture,
    // changement de langue) ; perdu si le type quitte le catalogue.
    let selected: string | null = null;
    const status = actionStatus(ctx, d);
    const create = (): void => {
      if (selected === null) {
        status.ok("gpu.chooseFirst");
        return;
      }
      const [variant = "", accelerator = "", shape = ""] = selected.split("|");
      run(
        ctx.api("runtime_create", { spec_key: { variant, accelerator, shape } }).then(
          (v) => {
            status.ok("gpu.created", { id: v.id });
            return loadRuntimes(ctx);
          },
          (e: unknown) => status.fail(e),
        ),
      );
    };
    d.listen(host, "change", (ev) => {
      const target = ev.target;
      if (target instanceof HTMLInputElement && target.name === "runtime-spec") selected = target.dataset["key"] ?? null;
    });
    bindZone(ctx, host, d, "catalog", {
      labelKey: "gpu.zone",
      emptyKey: "gpu.empty",
      isEmpty: (c) => c.specs.length === 0,
      emptyAction: (zd) => button(ctx, zd, "action.refresh", refresh),
      onRetry: refresh,
      render: (c, zd) => {
        const items = c.specs.map((spec, i) => {
          const id = `spec-${i}`;
          const key = `${spec.variant}|${spec.accelerator}|${spec.shape}`;
          const input = el("input", {
            attrs: { type: "radio", name: "runtime-spec", id, value: String(i), "data-key": key },
          });
          input.checked = spec.eligible && key === selected;
          const reasonId = `${id}-reason`;
          const lines = [
            el("span", {
              className: "spec__name",
              text: ctx.t("gpu.spec", { accelerator: spec.accelerator, variant: spec.variant, shape: spec.shape }),
            }),
            el("span", { className: "spec__rate", text: rateText(ctx, spec.rate) }),
            el("span", {
              className: "spec__eligibility",
              text: ctx.t(spec.eligible ? "gpu.eligible" : "gpu.notEligible"),
              attrs: { id: reasonId },
            }),
          ];
          if (!spec.eligible) {
            input.disabled = true;
            input.setAttribute("aria-describedby", reasonId);
          }
          return el(
            "li",
            {
              className: spec.eligible ? "spec" : "spec spec--disabled",
              attrs: {
                "data-accelerator": spec.accelerator,
                "data-eligible": String(spec.eligible),
              },
            },
            [input, el("label", { attrs: { for: id } }, lines)],
          );
        });
        return [
          el("fieldset", { className: "specs" }, [
            el("legend", { text: ctx.t("gpu.legend", { tier: c.subscription }) }),
            el("ul", { className: "spec-list" }, items),
          ]),
          button(ctx, zd, "gpu.create", create, "primary"),
          status.el,
          ageBlock(ctx, c.fetched_at, c.stale, zd),
          button(ctx, zd, "action.refresh", refresh),
        ];
      },
    });
    run(loadCatalog(ctx, false));
    return s.mounted();
  };
}
