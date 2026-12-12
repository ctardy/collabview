// Adresse sans écran.
import { Disposer, type Component } from "../component";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { select } from "../store";
import { el } from "../ui/dom";

export function notFoundScreen(ctx: Ctx): Component<RouteProps> {
  return (parent) => {
    const title = el("h1");
    const body = el("p");
    const back = el("a", { attrs: { href: "#/" } });
    const root = el("section", { className: "screen" }, [title, body, el("p", {}, [back])]);
    parent.append(root);
    const d = new Disposer();
    d.add(
      select(ctx.store, (s) => s.lang, () => {
        title.textContent = ctx.t("screen.notFound.title");
        body.textContent = ctx.t("screen.notFound.body");
        back.textContent = ctx.t("screen.notFound.back");
      }),
    );
    return {
      update: () => {},
      dispose: () => {
        d.dispose();
        root.remove();
      },
    };
  };
}
