// Formulaire de lancement généré depuis `params_schema` (EXF-RUN-013) :
// un champ par paramètre selon son type (texte, entier, nombre, booléen,
// énuméré, fichiers), bornes, valeurs par défaut, aide tirée de
// `description` (reliée par `aria-describedby`). Les problèmes
// (valeur requise, hors bornes…) sont rendus sous forme de clés de
// traduction : le bouton « Lancer » les affiche et reste désactivé. Rust
// revalide tout au lancement (`run_start`).
import type { Disposer } from "../component";
import type { ProjectFileView } from "../ipc/generated/ProjectFileView";
import type { Ctx } from "../state";
import { el } from "./dom";

export type ParamType = "string" | "integer" | "number" | "boolean" | "enum" | "files";

export interface ParamDef {
  name: string;
  type: ParamType;
  description: string;
  min: number | null;
  max: number | null;
  default: string | number | boolean | null;
  values: string[];
  extensions: string[];
}

/** Problème d'une saisie : clé de traduction et paramètres. */
export interface Problem {
  key: string;
  params: Record<string, string>;
}

const TYPES: readonly string[] = ["string", "integer", "number", "boolean", "enum", "files"];

function num(v: unknown, what: string): number | null {
  if (v === undefined) return null;
  if (typeof v !== "number" || !Number.isFinite(v)) throw new Error(`params_schema : ${what} non numérique`);
  return v;
}

/** Schéma enregistré (validé par Rust à l'enregistrement) → champs, triés
 * par nom (ordre stable de 07 §2). Un schéma illisible lève une erreur. */
export function parseSchema(json: string): ParamDef[] {
  const raw: unknown = JSON.parse(json);
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) throw new Error("params_schema : objet attendu");
  return Object.entries(raw as Record<string, unknown>)
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([name, spec]) => {
      if (typeof spec !== "object" || spec === null) throw new Error(`params_schema : ${name} illisible`);
      const o = spec as Record<string, unknown>;
      const type = o["type"];
      if (typeof type !== "string" || !TYPES.includes(type)) throw new Error(`params_schema : type de ${name} inconnu`);
      const dflt = o["default"];
      const values = o["values"];
      const exts = o["extensions"];
      return {
        name,
        type: type as ParamType,
        description: typeof o["description"] === "string" ? o["description"] : "",
        min: num(o["min"], `${name}.min`),
        max: num(o["max"], `${name}.max`),
        default: typeof dflt === "string" || typeof dflt === "number" || typeof dflt === "boolean" ? dflt : null,
        values: Array.isArray(values) ? values.filter((v): v is string => typeof v === "string") : [],
        extensions: Array.isArray(exts) ? exts.filter((v): v is string => typeof v === "string").map((e) => e.toLowerCase()) : [],
      };
    });
}

export interface ParamForm {
  /** Valeurs à envoyer (nom → valeur ; `files` : identifiants). */
  values(): Record<string, unknown>;
  /** Références de fichiers choisies (tous paramètres `files`). */
  fileIds(): string[];
  /** Problèmes de la saisie, dans l'ordre des champs. */
  problems(): Problem[];
  /** Texte lisible d'une valeur (confirmation). */
  summary(): string[];
}

const fieldId = (name: string): string => `param-${name}`;

/** Ajoute les champs à `host` ; `onChange` à chaque saisie. */
export function mountParamForm(
  host: HTMLElement,
  ctx: Ctx,
  d: Disposer,
  params: readonly ParamDef[],
  files: readonly ProjectFileView[],
  onChange: () => void,
): ParamForm {
  const readers: (() => { value: unknown; problems: Problem[]; text: string })[] = [];
  for (const p of params) {
    const id = fieldId(p.name);
    const helpId = `${id}-help`;
    const help = el("p", { className: "field__help", text: p.description, attrs: { id: helpId } });
    const label = el("label", { text: p.name, attrs: { for: id } });
    const wrap = el("div", { className: "field", attrs: { "data-param": p.name } });
    const described = { id, "aria-describedby": helpId };
    const required = (): Problem => ({ key: "launch.problem.required", params: { name: p.name } });
    const bounds = (v: number): Problem[] => {
      const out: Problem[] = [];
      if (p.min !== null && v < p.min) out.push({ key: "launch.problem.min", params: { name: p.name, min: String(p.min) } });
      if (p.max !== null && v > p.max) out.push({ key: "launch.problem.max", params: { name: p.name, max: String(p.max) } });
      return out;
    };
    switch (p.type) {
      case "boolean": {
        const input = el("input", { attrs: { ...described, type: "checkbox" } });
        input.checked = p.default === true;
        d.listen(input, "change", onChange);
        wrap.className = "field checkbox";
        wrap.append(input, label, help);
        readers.push(() => ({ value: input.checked, problems: [], text: String(input.checked) }));
        break;
      }
      case "enum": {
        const select = el(
          "select",
          { attrs: described },
          p.values.map((v) => el("option", { text: v, attrs: { value: v } })),
        );
        if (typeof p.default === "string") select.value = p.default;
        d.listen(select, "change", onChange);
        wrap.append(label, select, help);
        readers.push(() => ({ value: select.value, problems: p.values.includes(select.value) ? [] : [required()], text: select.value }));
        break;
      }
      case "files": {
        const allowed = files.filter((f) => p.extensions.length === 0 || p.extensions.some((e) => f.name.toLowerCase().endsWith(e)));
        const boxes = allowed.map((f) => {
          const box = el("input", { attrs: { type: "checkbox", id: `${id}-${f.id}`, value: f.id } });
          d.listen(box, "change", onChange);
          return { f, box, row: el("div", { className: "checkbox" }, [box, el("label", { text: f.name, attrs: { for: `${id}-${f.id}` } })]) };
        });
        const set = el("fieldset", { attrs: { "aria-describedby": helpId } }, [el("legend", { text: p.name }), ...boxes.map((b) => b.row), help]);
        if (boxes.length === 0) set.append(el("p", { text: ctx.t("launch.files.none") }));
        wrap.append(set);
        readers.push(() => {
          const chosen = boxes.filter((b) => b.box.checked);
          const n = chosen.length;
          const problems: Problem[] = [];
          if (p.min !== null && n < p.min) problems.push({ key: "launch.problem.files_min", params: { name: p.name, min: String(p.min) } });
          if (p.max !== null && n > p.max) problems.push({ key: "launch.problem.files_max", params: { name: p.name, max: String(p.max) } });
          return { value: chosen.map((b) => b.f.id), problems, text: chosen.map((b) => b.f.name).join(", ") };
        });
        break;
      }
      default: {
        const numeric = p.type === "integer" || p.type === "number";
        const attrs: Record<string, string> = { ...described, type: numeric ? "number" : "text" };
        if (numeric) attrs["step"] = p.type === "integer" ? "1" : "any";
        if (numeric && p.min !== null) attrs["min"] = String(p.min);
        if (numeric && p.max !== null) attrs["max"] = String(p.max);
        const input = el("input", { attrs });
        if (p.default !== null) input.value = String(p.default);
        d.listen(input, "input", onChange);
        wrap.append(label, input, help);
        readers.push(() => {
          const raw = input.value.trim();
          if (!numeric) return { value: input.value, problems: [], text: input.value };
          if (raw === "") return { value: undefined, problems: [required()], text: "" };
          const v = Number(raw);
          if (!Number.isFinite(v)) return { value: undefined, problems: [{ key: "launch.problem.number", params: { name: p.name } }], text: raw };
          if (p.type === "integer" && !Number.isInteger(v)) {
            return { value: undefined, problems: [{ key: "launch.problem.integer", params: { name: p.name } }], text: raw };
          }
          return { value: v, problems: bounds(v), text: raw };
        });
      }
    }
    host.append(wrap);
  }
  const read = (): { name: string; value: unknown; problems: Problem[]; text: string }[] =>
    readers.map((r, i) => ({ name: params[i]?.name ?? "", ...r() }));
  return {
    values: () => Object.fromEntries(read().filter((r) => r.value !== undefined).map((r) => [r.name, r.value])),
    fileIds: () => [...new Set(read().flatMap((r) => (Array.isArray(r.value) ? (r.value as string[]) : [])))],
    problems: () => read().flatMap((r) => r.problems),
    summary: () => read().filter((r) => !Array.isArray(r.value)).map((r) => `${r.name} = ${r.text}`),
  };
}
