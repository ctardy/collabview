// Projets (08 §2, jalon 4, 07 §1) : liste paginée (EXF-IPC-004), création,
// fiche du projet : données personnelles (EXF-PRJ-004, badge icône +
// texte), dossier de sortie par le sélecteur natif (EXF-PRJ-003,
// `project_pick_output_dir` : le chemin ne transite jamais de la webview
// vers Rust, il n'est affiché qu'en lecture), exécuteur des prompts `text` (EXF-PRM-004), fichiers
// d'entrée référencés par le sélecteur natif (EXF-PRJ-005), archivage,
// suppression confirmée par une boîte native qui affiche les volumes
// (EXF-PRJ-002, ENF-SEC-008) et prompts du projet avec « Lancer »
// désactivé et ses raisons (EXF-PRJ-003, EXF-PRM-004).
import type { Disposer } from "../component";
import type { Component } from "../component";
import { loadExecutors, loadProject, loadProjects, loadPrompts } from "../data";
import { formatDateTime, formatNumber } from "../i18n/format";
import type { ErrorCode } from "../ipc/generated/ErrorCode";
import type { ProjectDetailView } from "../ipc/generated/ProjectDetailView";
import type { ProjectView } from "../ipc/generated/ProjectView";
import type { PromptView } from "../ipc/generated/PromptView";
import type { RouteProps } from "../router";
import type { Ctx } from "../state";
import { el } from "../ui/dom";
import { statusBadge } from "../ui/statusBadge";
import { actionStatus, bindZone, button, pair, run, screenParts, type ActionStatus } from "./common";
import { launchHref } from "./runs";

/** Adresse de la fiche d'un projet. */
export const projectHref = (id: string): string => `#/projects/${encodeURIComponent(id)}`;

/** Adresse de l'éditeur d'un prompt (`new` : création). */
export const promptHref = (projectId: string, promptId: string): string =>
  `#/prompt/${encodeURIComponent(projectId)}/${encodeURIComponent(promptId)}`;

/** Champ libellé + saisie. */
function field(ctx: Ctx, id: string, key: string, input: HTMLElement): HTMLElement {
  return el("div", { className: "field" }, [el("label", { text: ctx.t(key), attrs: { for: id } }), input]);
}

/** Badge « données personnelles » (icône et texte, ENF-ACC-004). */
function sensitiveBadge(ctx: Ctx, d: Disposer, host: HTMLElement): void {
  const b = statusBadge(host, { tone: "warn", label: ctx.t("project.sensitive.badge") });
  d.add(() => b.dispose());
}

/**
 * « Lancer » : désactivé avec la liste des raisons reliée par
 * `aria-describedby` (EXF-PRJ-003, EXF-PRM-004) ; sans raison, lien vers
 * le formulaire de lancement (jalon 5, EXF-RUN-013 ; raccourci `N`,
 * ENF-ACC-002).
 */
export function launchControl(ctx: Ctx, p: PromptView): HTMLElement {
  const blockers: readonly ErrorCode[] = p.launch_blockers;
  const reasonsId = `launch-reasons-${p.id}`;
  const launch =
    blockers.length === 0
      ? el("a", {
          text: ctx.t("prompt.launch"),
          className: "button",
          attrs: { href: launchHref(p.project_id, p.id), "data-action": "prompt.launch", "aria-keyshortcuts": "N" },
        })
      : el("button", {
          text: ctx.t("prompt.launch"),
          attrs: { type: "button", disabled: "", "aria-describedby": reasonsId, "data-action": "prompt.launch" },
        });
  const reasons = el(
    "ul",
    { className: "launch-reasons", attrs: { id: reasonsId } },
    blockers.map((code) => el("li", { text: ctx.t(`error.${code}`), attrs: { "data-code": code } })),
  );
  return el("div", { className: "launch" }, [launch, reasons]);
}

function projectList(ctx: Ctx, d: Disposer, root: HTMLElement): void {
  const status = actionStatus(ctx, d);
  const listHost = el("div");
  const nameInput = el("input", { attrs: { id: "project-new-name", type: "text", maxlength: "120", required: "" } });
  const sensitive = el("input", { attrs: { type: "checkbox", id: "project-new-sensitive" } });
  const create = (): void => {
    status.clear();
    run(
      ctx
        .api("project_save", {
          project_id: null,
          name: nameInput.value,
          description: "",
          sensitive: sensitive.checked,
          executor_prompt_id: null,
        })
        .then(
          (p) => {
            ctx.store.set((s) => ({ ...s, projects: { ...s.projects, data: null } }));
            window.location.hash = projectHref(p.id);
          },
          (e: unknown) => {
            status.fail(e);
            nameInput.focus();
          },
        ),
    );
  };
  const form = el("form", { className: "project-new", attrs: { "aria-labelledby": "project-new-title" } }, [
    el("h2", { text: ctx.t("project.new"), attrs: { id: "project-new-title" } }),
    field(ctx, "project-new-name", "project.name", nameInput),
    el("div", { className: "checkbox" }, [
      sensitive,
      el("label", { text: ctx.t("project.sensitive"), attrs: { for: "project-new-sensitive" } }),
    ]),
    el("button", { text: ctx.t("project.create"), attrs: { type: "submit", "data-action": "project.create" } }),
  ]);
  d.listen(form, "submit", (ev: Event) => {
    ev.preventDefault();
    create();
  });
  root.append(listHost, form, status.el);

  bindZone(ctx, listHost, d, "projects", {
    labelKey: "project.list",
    emptyKey: "project.list.empty",
    isEmpty: (p) => p.items.length === 0,
    onRetry: () => run(loadProjects(ctx)),
    render: (page, zd) => {
      const items = page.items.map((p: ProjectView) => {
        const li = el("li", {}, [el("a", { text: p.name, attrs: { href: projectHref(p.id) } })]);
        if (p.sensitive) sensitiveBadge(ctx, zd, li);
        return li;
      });
      const nodes: Node[] = [el("ul", { className: "project-list" }, items)];
      if (page.next_cursor !== null) nodes.push(button(ctx, zd, "list.more", () => run(loadProjects(ctx, true))));
      return nodes;
    },
  });
  run(loadProjects(ctx));
}

function promptItems(ctx: Ctx, projectId: string, prompts: readonly PromptView[]): HTMLElement {
  return el(
    "ul",
    { className: "prompt-list" },
    prompts.map((p) =>
      el("li", { attrs: { "data-prompt": p.id } }, [
        el("a", { text: p.title, attrs: { href: promptHref(projectId, p.id) } }),
        el("span", { text: ctx.t(`prompt.kind.${p.kind}`) }),
        el("span", { text: ctx.t("prompt.version", { n: String(p.current_version) }) }),
        launchControl(ctx, p),
      ]),
    ),
  );
}

function detailForm(ctx: Ctx, zd: Disposer, v: ProjectDetailView, status: ActionStatus): Node[] {
  const p = v.project;
  const lang = ctx.store.get().lang;
  const save = (patch: Partial<ProjectView>): void => {
    status.clear();
    const next = { ...p, ...patch };
    run(
      ctx
        .api("project_save", {
          project_id: p.id,
          name: next.name,
          description: next.description,
          sensitive: next.sensitive,
          executor_prompt_id: next.executor_prompt_id,
        })
        .then(
          () => {
            status.ok("project.saved");
            return refreshDetail(ctx, p.id);
          },
          (e: unknown) => status.fail(e),
        ),
    );
  };
  const name = el("input", { attrs: { id: "project-name", type: "text", maxlength: "120" } });
  name.value = p.name;
  const description = el("textarea", { attrs: { id: "project-description", maxlength: "10000", rows: "3" } });
  description.value = p.description;
  const sensitive = el("input", { attrs: { type: "checkbox", id: "project-sensitive" } });
  sensitive.checked = p.sensitive;
  zd.listen(sensitive, "change", () => save({ sensitive: sensitive.checked }));
  const form = el("form", { className: "project-edit" }, [
    field(ctx, "project-name", "project.name", name),
    field(ctx, "project-description", "project.description", description),
    el("button", { text: ctx.t("project.save"), attrs: { type: "submit", "data-action": "project.save" } }),
  ]);
  zd.listen(form, "submit", (ev: Event) => {
    ev.preventDefault();
    save({ name: name.value, description: description.value });
  });

  const chooseDir = (): void => {
    status.clear();
    run(
      ctx.api("project_pick_output_dir", { project_id: p.id }).then(
        (out) => {
          if (out.project === null) {
            status.ok("project.output.cancelled");
            return null;
          }
          status.ok("project.saved");
          return refreshDetail(ctx, p.id);
        },
        (e: unknown) => status.fail(e),
      ),
    );
  };

  const executor = el("select", { attrs: { id: "project-executor" } });
  executor.append(el("option", { text: ctx.t("project.executor.none"), attrs: { value: "" } }));
  // Tous les prompts `code` non archivés du projet (toutes pages), plus
  // l'exécuteur désigné s'il a été archivé depuis : il reste désigné (07 §1).
  for (const pr of ctx.store.get().executors.data ?? []) {
    if (pr.kind !== "code" || (pr.archived_at !== null && pr.id !== p.executor_prompt_id)) continue;
    const label = pr.archived_at === null ? pr.title : ctx.t("project.executor.archived", { title: pr.title });
    executor.append(el("option", { text: label, attrs: { value: pr.id } }));
  }
  executor.value = p.executor_prompt_id ?? "";
  zd.listen(executor, "change", () => save({ executor_prompt_id: executor.value === "" ? null : executor.value }));

  const addFile = (): void => {
    status.clear();
    run(
      ctx.api("project_add_file", { project_id: p.id }).then(
        (out) => {
          if (out.file === null) status.ok("project.files.cancelled");
          else {
            status.ok("project.files.added", { name: out.file.name });
            return loadProject(ctx, p.id);
          }
          return null;
        },
        (e: unknown) => status.fail(e),
      ),
    );
  };
  const removeFile = (fileId: string): void => {
    status.clear();
    run(
      ctx.api("project_remove_file", { project_id: p.id, project_file_id: fileId }).then(
        () => {
          status.ok("project.files.removed");
          return loadProject(ctx, p.id);
        },
        (e: unknown) => status.fail(e),
      ),
    );
  };
  const files = el(
    "ul",
    { className: "project-files" },
    v.files.map((f) =>
      el("li", {}, [
        el("span", { text: f.name, attrs: { title: f.local_path } }),
        el("span", { text: ctx.t("project.files.size", { value: formatNumber(f.size_bytes, lang, 0) }) }),
        button(ctx, zd, "project.files.remove", () => removeFile(f.id)),
      ]),
    ),
  );

  const archive = (): void => {
    status.clear();
    run(
      ctx.api("project_archive", { project_id: p.id }).then(
        () => {
          status.ok("project.archived");
          return loadProject(ctx, p.id);
        },
        (e: unknown) => status.fail(e),
      ),
    );
  };
  const remove = (): void => {
    status.clear();
    run(
      ctx.api("project_delete", { project_id: p.id }).then(
        () => {
          ctx.store.set((s) => ({ ...s, projects: { ...s.projects, data: null } }));
          window.location.hash = "#/projects";
        },
        (e: unknown) => status.fail(e),
      ),
    );
  };

  const head = el("div", { className: "project-head" }, [el("h2", { text: p.name })]);
  if (p.sensitive) sensitiveBadge(ctx, zd, head);
  const facts = el("dl", {}, [
    ...pair(ctx.t("project.output"), p.output_dir ?? ctx.t("project.output.none")),
    ...pair(ctx.t("project.created"), formatDateTime(new Date(p.created_at), lang)),
    ...(p.archived_at === null ? [] : pair(ctx.t("project.archivedAt"), formatDateTime(new Date(p.archived_at), lang))),
  ]);
  return [
    head,
    facts,
    form,
    el("div", { className: "checkbox" }, [
      sensitive,
      el("label", { text: ctx.t("project.sensitive"), attrs: { for: "project-sensitive" } }),
    ]),
    el("p", { className: "hint", text: ctx.t("project.sensitive.hint") }),
    button(ctx, zd, "project.output.choose", chooseDir),
    field(ctx, "project-executor", "project.executor", executor),
    el("h3", { text: ctx.t("project.files") }),
    el("p", { className: "hint", text: ctx.t("project.files.hint") }),
    files,
    button(ctx, zd, "project.files.add", addFile),
    el("div", { className: "danger" }, [
      button(ctx, zd, "project.archive", archive),
      button(ctx, zd, "project.delete", remove, "danger"),
    ]),
  ];
}

function projectDetail(ctx: Ctx, d: Disposer, root: HTMLElement, projectId: string): void {
  const status = actionStatus(ctx, d);
  const detailHost = el("div");
  const promptsHost = el("div");
  const back = el("a", { text: ctx.t("project.back"), attrs: { href: "#/projects" } });
  const newPrompt = el("a", { text: ctx.t("prompt.new"), attrs: { href: promptHref(projectId, "new"), "data-action": "prompt.new" } });
  root.append(back, status.el, detailHost, el("h2", { text: ctx.t("project.prompts") }), newPrompt, promptsHost);
  bindZone(ctx, detailHost, d, "project", {
    labelKey: "project.detail",
    emptyKey: "project.detail.empty",
    isEmpty: () => false,
    onRetry: () => run(loadProject(ctx, projectId)),
    render: (v, zd) => (v.project.id === projectId ? detailForm(ctx, zd, v, status) : []),
  });
  bindZone(ctx, promptsHost, d, "prompts", {
    labelKey: "project.prompts",
    emptyKey: "project.prompts.empty",
    isEmpty: (p) => p.items.length === 0,
    onRetry: () => run(loadPrompts(ctx, projectId)),
    render: (page, zd) => {
      const nodes: Node[] = [promptItems(ctx, projectId, page.items)];
      if (page.next_cursor !== null) nodes.push(button(ctx, zd, "list.more", () => run(loadPrompts(ctx, projectId, true))));
      return nodes;
    },
  });
  ctx.store.set((s) => ({
    ...s,
    project: { ...s.project, data: null },
    prompts: { ...s.prompts, data: null },
    executors: { ...s.executors, data: null },
  }));
  run(refreshDetail(ctx, projectId));
}

/**
 * Recharge la fiche : prompts (page affichée) et exécuteurs possibles
 * (toutes les pages) d'abord, puis le projet, dont le rendu lit les
 * exécuteurs.
 */
function refreshDetail(ctx: Ctx, projectId: string): Promise<unknown> {
  return Promise.all([loadPrompts(ctx, projectId), loadExecutors(ctx, projectId)]).then(() => loadProject(ctx, projectId));
}

export function projectsScreen(ctx: Ctx): Component<RouteProps> {
  return (parent, props) => {
    const s = screenParts(parent, ctx, "screen.projects.title", "projects");
    const id = props.segments[1];
    if (id === undefined) projectList(ctx, s.d, s.root);
    else projectDetail(ctx, s.d, s.root, id);
    return s.mounted();
  };
}
