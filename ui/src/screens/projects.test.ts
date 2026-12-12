// Écrans du jalon 4 (projets et prompts). Commandes simulées (`fakeCtx`) :
// la part Rust de chaque critère est prouvée dans
// `crates/app/tests/projects.rs` et `crates/core/tests/prompts.rs` ; un
// test qui ne prouve que l'écran est nommé `partial_*` (12 §2).
import { afterEach, describe, expect, test } from "vitest";
import { appError, fakeCtx, settle, type FakeCtx, type Handlers } from "../fakeCtx";
import { translate } from "../i18n/i18n";
import type { ErrorCode } from "../ipc/generated/ErrorCode";
import type { ProjectDetailView } from "../ipc/generated/ProjectDetailView";
import type { ProjectView } from "../ipc/generated/ProjectView";
import type { PromptDetailView } from "../ipc/generated/PromptDetailView";
import type { PromptDiffView } from "../ipc/generated/PromptDiffView";
import type { PromptView } from "../ipc/generated/PromptView";
import type { RouteProps } from "../router";
import { mountShell } from "../shell";
import type { Component } from "../component";
import type { Ctx } from "../state";
import { projectsScreen } from "./projects";
import { promptScreen } from "./prompt";

const NOW = Date.UTC(2026, 11, 12, 9, 0, 0);
const t = (key: string, params?: Readonly<Record<string, string>>): string => translate("fr", key, params);
const PID = "01kc0000000000000000000001";
const QID = "01kc0000000000000000000002";

const project = (over: Partial<ProjectView> = {}): ProjectView => ({
  id: PID,
  name: "Image vers 3D",
  description: "",
  sensitive: false,
  output_dir: null,
  executor_prompt_id: null,
  created_at: NOW,
  updated_at: NOW,
  archived_at: null,
  ...over,
});

const prompt = (over: Partial<PromptView> = {}): PromptView => ({
  id: QID,
  project_id: PID,
  title: "maillage",
  kind: "code",
  current_version: 2,
  created_at: NOW,
  archived_at: null,
  launch_blockers: ["OUTPUT_DIR_MISSING", "RUNS_NOT_AVAILABLE"],
  ...over,
});

const detail = (p: ProjectView = project()): ProjectDetailView => ({ project: p, files: [] });

const promptDetail = (p: PromptView = prompt()): PromptDetailView => ({
  prompt: p,
  version: { version: 2, body: "x = 2\n", params_schema: "{}", created_at: NOW },
  versions: [
    { version: 1, created_at: NOW - 1000 },
    { version: 2, created_at: NOW },
  ],
});

const base: Handlers = {
  project_get: () => detail(),
  prompt_list: () => ({ items: [prompt()], next_cursor: null }),
};

const mounted = new Set<() => void>();
afterEach(() => {
  for (const release of [...mounted]) release();
  window.location.hash = "";
});

function screen(f: FakeCtx, which: (ctx: Ctx) => Component<RouteProps>, segments: string[]): HTMLElement {
  const host = document.createElement("div");
  document.body.append(host);
  const view = which(f.ctx)(host, { segments });
  const release = (): void => {
    if (mounted.delete(release)) {
      view.dispose();
      host.remove();
    }
  };
  mounted.add(release);
  return host;
}

const click = (host: HTMLElement, action: string): void => {
  const b = host.querySelector<HTMLButtonElement>(`[data-action="${action}"]`);
  if (b === null) throw new Error(`bouton ${action} absent`);
  b.click();
};

const reasons = (host: HTMLElement): string[] =>
  [...host.querySelectorAll<HTMLElement>(".launch-reasons li")].map((li) => li.dataset["code"] ?? "");

describe("Projets", () => {
  test("partial_ipc_004_project_list_loads_the_next_page_and_appends_it", async () => {
    const pages = [
      { items: [project({ id: "a", name: "A" })], next_cursor: "c1" },
      { items: [project({ id: "b", name: "B" })], next_cursor: null },
    ];
    const f = fakeCtx({ project_list: () => pages.shift() ?? appError("UNREGISTERED_ERROR") }, "fr", NOW);
    const host = screen(f, projectsScreen, ["projects"]);
    await settle();
    click(host, "list.more");
    await settle();
    const inputs = f.calls.filter((c) => c.cmd === "project_list").map((c) => c.input);
    expect(inputs).toEqual([
      { cursor: null, limit: 50, include_archived: false },
      { cursor: "c1", limit: 50, include_archived: false },
    ]);
    expect([...host.querySelectorAll(".project-list a")].map((a) => a.textContent)).toEqual(["A", "B"]);
    expect(host.querySelector('[data-action="list.more"]')).toBeNull();
  });

  test("partial_prj_004_sensitive_badge_has_icon_and_text_on_list_and_detail", async () => {
    const f = fakeCtx(
      {
        ...base,
        project_list: () => ({ items: [project({ sensitive: true }), project({ id: "b", name: "B" })], next_cursor: null }),
        project_get: () => detail(project({ sensitive: true })),
      },
      "fr",
      NOW,
    );
    const list = screen(f, projectsScreen, ["projects"]);
    await settle();
    const badges = list.querySelectorAll(".badge");
    expect(badges).toHaveLength(1);
    expect(badges[0]?.querySelector(".badge__icon")?.getAttribute("aria-hidden")).toBe("true");
    expect(badges[0]?.textContent).toContain(t("project.sensitive.badge"));
    const page = screen(f, projectsScreen, ["projects", PID]);
    await settle();
    expect(page.querySelector(".project-head .badge")?.textContent).toContain(t("project.sensitive.badge"));
    expect(page.querySelector<HTMLInputElement>("#project-sensitive")?.checked).toBe(true);
  });

  test("partial_prj_004_create_sends_the_sensitive_flag", async () => {
    const f = fakeCtx({ project_save: () => project({ sensitive: true }), project_list: () => ({ items: [], next_cursor: null }) }, "fr", NOW);
    const host = screen(f, projectsScreen, ["projects"]);
    await settle();
    const name = host.querySelector<HTMLInputElement>("#project-new-name");
    const sensitive = host.querySelector<HTMLInputElement>("#project-new-sensitive");
    if (name === null || sensitive === null) throw new Error("formulaire absent");
    name.value = "Photos";
    sensitive.checked = true;
    click(host, "project.create");
    await settle();
    expect(f.calls.find((c) => c.cmd === "project_save")?.input).toEqual({
      project_id: null,
      name: "Photos",
      description: "",
      sensitive: true,
      executor_prompt_id: null,
    });
    expect(window.location.hash).toBe(`#/projects/${PID}`);
  });

  test("partial_prj_003_launch_is_disabled_with_reasons_and_output_dir_comes_from_the_native_picker", async () => {
    const f = fakeCtx(
      { ...base, project_pick_output_dir: () => ({ project: project({ output_dir: "D:\\sorties" }) }) },
      "fr",
      NOW,
    );
    const host = screen(f, projectsScreen, ["projects", PID]);
    await settle();
    const launch = host.querySelector<HTMLButtonElement>('[data-action="prompt.launch"]');
    expect(launch?.disabled).toBe(true);
    const list = host.querySelector(`#${launch?.getAttribute("aria-describedby") ?? "absent"}`);
    expect(list?.textContent).toContain(t("error.OUTPUT_DIR_MISSING"));
    expect(reasons(host)).toEqual(["OUTPUT_DIR_MISSING", "RUNS_NOT_AVAILABLE"]);
    expect(host.textContent).toContain(t("project.output.none"));
    click(host, "project.output.choose");
    await settle();
    // Le chemin n'est jamais envoyé par l'interface : Rust ouvre le
    // sélecteur et enregistre le dossier.
    expect(f.calls.find((c) => c.cmd === "project_pick_output_dir")?.input).toEqual({ project_id: PID });
    expect(f.calls.some((c) => c.cmd === "pick_directory" || c.cmd === "project_save")).toBe(false);
    expect(f.calls.filter((c) => c.cmd === "project_get")).toHaveLength(2);
    expect(host.querySelector('[aria-live="polite"]')?.textContent).toBe(t("project.saved"));
  });

  test("partial_prm_004_text_prompt_shows_no_executor_and_executor_choices_are_code_prompts", async () => {
    const text = prompt({ id: "t", title: "consigne", kind: "text", launch_blockers: ["NO_EXECUTOR", "RUNS_NOT_AVAILABLE"] });
    const f = fakeCtx({ ...base, prompt_list: () => ({ items: [prompt(), text], next_cursor: null }) }, "fr", NOW);
    const host = screen(f, projectsScreen, ["projects", PID]);
    await settle();
    const li = host.querySelector('[data-prompt="t"]');
    expect(li?.textContent).toContain(t("error.NO_EXECUTOR"));
    const options = [...host.querySelectorAll<HTMLOptionElement>("#project-executor option")].map((o) => o.value);
    expect(options).toEqual(["", QID]);
  });

  test("partial_prj_005_input_files_are_added_by_the_native_picker_and_cancel_adds_nothing", async () => {
    const answers = [
      { file: null },
      { file: { id: "f", name: "photo.jpg", local_path: "D:\\photo.jpg", size_bytes: 6, sha256: "ab", added_at: NOW } },
    ];
    const f = fakeCtx({ ...base, project_add_file: () => answers.shift() ?? appError("UNREGISTERED_ERROR") }, "fr", NOW);
    const host = screen(f, projectsScreen, ["projects", PID]);
    await settle();
    click(host, "project.files.add");
    await settle();
    expect(host.querySelector('[aria-live="polite"]')?.textContent).toBe(t("project.files.cancelled"));
    expect(f.calls.filter((c) => c.cmd === "project_get")).toHaveLength(1);
    click(host, "project.files.add");
    await settle();
    expect(f.calls.find((c) => c.cmd === "project_add_file")?.input).toEqual({ project_id: PID });
    expect(host.querySelector('[aria-live="polite"]')?.textContent).toBe(t("project.files.added", { name: "photo.jpg" }));
    expect(f.calls.filter((c) => c.cmd === "project_get")).toHaveLength(2);
  });

  test("partial_prj_002_delete_goes_through_rust_and_a_refusal_is_announced", async () => {
    const answers = [appError("NOT_CONFIRMED", {}, "user_action"), { prompts: 3, prompt_versions: 3, files: 0, runs: 5, artifacts: 0 }];
    const f = fakeCtx({ ...base, project_delete: () => answers.shift() ?? appError("UNREGISTERED_ERROR") }, "fr", NOW);
    window.location.hash = `#/projects/${PID}`;
    const host = screen(f, projectsScreen, ["projects", PID]);
    await settle();
    click(host, "project.delete");
    await settle();
    expect(f.calls.find((c) => c.cmd === "project_delete")?.input).toEqual({ project_id: PID });
    expect(host.querySelector('[aria-live="polite"]')?.textContent).toContain("NOT_CONFIRMED");
    expect(window.location.hash).toBe(`#/projects/${PID}`);
    click(host, "project.delete");
    await settle();
    expect(window.location.hash).toBe("#/projects");
  });

  test("partial_prm_004_executor_choices_cover_every_page_and_keep_an_archived_executor", async () => {
    const exe2 = prompt({ id: "e2", title: "exécuteur 2" });
    const archived = prompt({ id: "old", title: "ancien", archived_at: NOW });
    const text = prompt({ id: "t", title: "consigne", kind: "text" });
    const pages: Record<string, { items: PromptView[]; next_cursor: string | null }> = {
      first: { items: [prompt(), text], next_cursor: "c1" },
      c1: { items: [archived, exe2], next_cursor: null },
    };
    const f = fakeCtx(
      {
        ...base,
        project_get: () => detail(project({ executor_prompt_id: "old" })),
        prompt_list: (i) => pages[i.cursor ?? "first"] ?? appError("UNREGISTERED_ERROR"),
        project_save: () => project({ executor_prompt_id: "e2" }),
      },
      "fr",
      NOW,
    );
    const host = screen(f, projectsScreen, ["projects", PID]);
    await settle();
    const options = (): string[] =>
      [...host.querySelectorAll<HTMLOptionElement>("#project-executor option")].map((o) => o.value);
    // Tous les prompts `code` non archivés, toutes pages confondues, et
    // l'exécuteur archivé encore désigné (07 §1), sélectionné.
    expect(options()).toEqual(["", QID, "old", "e2"]);
    expect(host.querySelector<HTMLSelectElement>("#project-executor")?.value).toBe("old");
    // La liste affichée, elle, reste paginée.
    expect(host.querySelectorAll(".prompt-list > li")).toHaveLength(2);
    // Après un enregistrement, la liste des exécuteurs est rechargée.
    const before = f.calls.filter((c) => c.cmd === "prompt_list").length;
    const select = host.querySelector<HTMLSelectElement>("#project-executor");
    if (select === null) throw new Error("liste des exécuteurs absente");
    select.value = "e2";
    select.dispatchEvent(new Event("change"));
    await settle();
    const lists = f.calls.filter((c) => c.cmd === "prompt_list").map((c) => c.input as { cursor: string | null });
    expect(lists.length - before).toBeGreaterThanOrEqual(2);
    expect(lists.slice(before).map((i) => i.cursor)).toContain("c1");
  });

  test("partial_prj_005_remove_file_names_its_project", async () => {
    const file = { id: "f", name: "photo.jpg", local_path: "D:\\photo.jpg", size_bytes: 6, sha256: "ab", added_at: NOW };
    const f = fakeCtx({ ...base, project_get: () => ({ project: project(), files: [file] }), project_remove_file: () => null }, "fr", NOW);
    const host = screen(f, projectsScreen, ["projects", PID]);
    await settle();
    click(host, "project.files.remove");
    await settle();
    expect(f.calls.find((c) => c.cmd === "project_remove_file")?.input).toEqual({ project_id: PID, project_file_id: "f" });
  });
});

describe("Éditeur de prompt", () => {
  const editorHandlers: Handlers = {
    prompt_get: () => promptDetail(),
    prompt_save: () => promptDetail(prompt({ current_version: 3 })),
    prompt_diff: () => ({
      from: 1,
      to: 2,
      lines: [
        { op: "same", text: "import os" },
        { op: "removed", text: "x = 1" },
        { op: "added", text: "x = 2" },
      ],
    }),
  };

  test("partial_prm_001_save_creates_a_new_version_and_diff_marks_lines_with_text", async () => {
    const f = fakeCtx(editorHandlers, "fr", NOW);
    const host = screen(f, promptScreen, ["prompt", PID, QID]);
    await settle();
    const body = host.querySelector<HTMLTextAreaElement>("#prompt-body");
    if (body === null) throw new Error("éditeur absent");
    expect(body.value).toBe("x = 2\n");
    body.value = "x = 3\n";
    click(host, "prompt.save");
    await settle();
    expect(f.calls.find((c) => c.cmd === "prompt_save")?.input).toEqual({
      prompt_id: QID,
      project_id: null,
      title: null,
      kind: null,
      body: "x = 3\n",
      params_schema: "{}",
    });
    expect(host.textContent).toContain(t("prompt.saved", { n: "3" }));
    click(host, "prompt.diff.compare");
    await settle();
    const lines = [...host.querySelectorAll<HTMLElement>(".diff li")];
    expect(lines.map((l) => l.querySelector(".diff__sign")?.textContent)).toEqual([" ", "-", "+"]);
    expect(lines[1]?.textContent).toContain(t("prompt.diff.removed"));
    expect(lines[2]?.textContent).toContain(t("prompt.diff.added"));
  });

  test("partial_prm_001_a_stale_diff_response_is_ignored", async () => {
    const diff = (text: string): PromptDiffView => ({ from: 1, to: 2, lines: [{ op: "added", text }] });
    let releaseFirst: (d: PromptDiffView) => void = () => undefined;
    const first = new Promise<PromptDiffView>((r) => {
      releaseFirst = r;
    });
    let n = 0;
    const f = fakeCtx(
      {
        ...editorHandlers,
        prompt_diff: () => {
          n += 1;
          return n === 1 ? (first as unknown as PromptDiffView) : diff("récent");
        },
      },
      "fr",
      NOW,
    );
    const host = screen(f, promptScreen, ["prompt", PID, QID]);
    await settle();
    click(host, "prompt.diff.compare");
    click(host, "prompt.diff.compare");
    await settle();
    releaseFirst(diff("périmé"));
    await settle();
    const shown = [...host.querySelectorAll<HTMLElement>(".diff li code")].map((c) => c.textContent);
    expect(shown).toEqual(["récent"]);
  });

  test("partial_prm_003_editor_explains_that_a_parameter_is_a_python_value", async () => {
    const f = fakeCtx(editorHandlers, "fr", NOW);
    const host = screen(f, promptScreen, ["prompt", PID, QID]);
    await settle();
    const hint = t("prompt.body.hint", { example: "p = {{f}}" });
    expect(host.textContent).toContain(hint);
    expect(hint).toContain("p = {{f}}, jamais dans des guillemets");
    expect(translate("en", "prompt.body.hint", { example: "p = {{f}}" })).toContain("p = {{f}}, never inside quotes");
  });

  test("partial_prm_002_a_refused_schema_is_announced_and_focus_returns_to_the_body", async () => {
    const f = fakeCtx({ ...editorHandlers, prompt_save: () => appError("INVALID_INPUT", { detail: "params_schema : seed" }, "user_action") }, "fr", NOW);
    const host = screen(f, promptScreen, ["prompt", PID, QID]);
    await settle();
    click(host, "prompt.save");
    await settle();
    expect(host.querySelector('[aria-live="polite"]')?.textContent).toContain("INVALID_INPUT");
    expect(document.activeElement?.id).toBe("prompt-body");
  });

  test("partial_prm_004_editor_launch_is_disabled_with_its_reasons", async () => {
    const blockers: ErrorCode[] = ["NO_EXECUTOR", "RUNS_NOT_AVAILABLE"];
    const f = fakeCtx({ ...editorHandlers, prompt_get: () => promptDetail(prompt({ kind: "text", launch_blockers: blockers })) }, "fr", NOW);
    const host = screen(f, promptScreen, ["prompt", PID, QID]);
    await settle();
    expect(host.querySelector<HTMLButtonElement>('[data-action="prompt.launch"]')?.disabled).toBe(true);
    expect(reasons(host)).toEqual(blockers);
  });

  test("partial_ui_010_emergency_shortcut_is_inactive_in_the_prompt_editor", async () => {
    const f = fakeCtx({ ...editorHandlers, runtime_stop_all: () => ({ results: [], discovered: [], store_error: null }),
      runtime_list: () => appError("COLAB_UNAVAILABLE"),
      usage_summary: () => appError("COLAB_UNAVAILABLE"),
    }, "fr", NOW);
    const root = document.createElement("div");
    document.body.append(root);
    const media = { matches: false, addEventListener: () => {}, removeEventListener: () => {} } as unknown as MediaQueryList;
    const shell = mountShell(root, f.ctx, media);
    const release = (): void => {
      if (mounted.delete(release)) {
        shell.dispose();
        root.remove();
      }
    };
    mounted.add(release);
    const view = promptScreen(f.ctx)(root, { segments: ["prompt", PID, QID] });
    mounted.add(() => view.dispose());
    await settle();
    const combo = (target: HTMLElement): void => {
      target.dispatchEvent(new KeyboardEvent("keydown", { code: "KeyS", key: "S", ctrlKey: true, altKey: true, shiftKey: true, bubbles: true }));
    };
    for (const id of ["prompt-body", "prompt-schema", "prompt-dup-title"]) {
      const field = root.querySelector<HTMLElement>(`#${id}`);
      if (field === null) throw new Error(`${id} absent`);
      combo(field);
    }
    await settle();
    expect(f.calls.filter((c) => c.cmd === "runtime_stop_all")).toHaveLength(0);
    combo(root);
    await settle();
    expect(f.calls.filter((c) => c.cmd === "runtime_stop_all")).toHaveLength(1);
  });
});
