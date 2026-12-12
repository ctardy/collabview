import { describe, expect, test } from "vitest";
// @ts-expect-error : module JavaScript sans déclaration de types.
import { lintSource } from "./lint-ui.mjs";

type Violation = { line: number; rule: string; message: string };
const lint = (code: string): Violation[] => lintSource("x.ts", code) as Violation[];

describe("ENF-UIS-003", () => {
  test("enf_uis_003_lint_flags_every_forbidden_api", () => {
    const code = [
      "a.innerHTML = b;",
      "a.outerHTML = b;",
      "a.insertAdjacentHTML('beforeend', b);",
      "a['innerHTML'] = b;",
      "document.write(b);",
      "document.writeln(b);",
      "eval(b);",
      "new Function(b);",
      "Function(b);",
      "setTimeout('x()', 1);",
      "a.setAttribute('onclick', b);",
    ].join("\n");
    const v = lint(code).filter((x) => x.rule === "ENF-UIS-003");
    expect(v.map((x) => x.line)).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
  });

  test("enf_uis_003_lint_flags_indirect_access_to_forbidden_apis", () => {
    const code = [
      "Reflect.set(a, 'innerHTML', b);",
      "Object.assign(a, { innerHTML: b });",
      "Object.assign(a, { outerHTML });",
      "window.eval(b);",
      "const e = eval;",
      "(0, eval)(b);",
      "globalThis.Function(b);",
      "window.document.write(b);",
      "a.srcdoc = b;",
      "new DOMParser().parseFromString(b, 'text/html');",
      "document.createRange().createContextualFragment(b);",
      "a.setHTMLUnsafe(b);",
    ].join("\n");
    const v = lint(code).filter((x) => x.rule === "ENF-UIS-003");
    expect(v.map((x) => x.line)).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
  });

  test("enf_uis_003_lint_accepts_safe_dom_apis", () => {
    expect(lint("a.textContent = t('k'); a.replaceChildren(b); setTimeout(() => f(), 1); a.setAttribute('role', 'alert');")).toEqual([]);
  });
});

describe("ENF-I18N-001", () => {
  test("enf_i18n_001_lint_flags_hard_coded_display_text", () => {
    const code = [
      "a.textContent = 'Bonjour';",
      "el('p', { text: 'Bonjour' });",
      "a.setAttribute('aria-label', 'Fermer');",
      "el('a', { attrs: { title: 'Aide' } });",
      "a.textContent = `Bonjour ${n}`;",
      "el('b', { attrs: { 'aria-label': 'X' } });",
    ].join("\n");
    expect(lint(code).map((x) => [x.line, x.rule])).toEqual([
      [1, "ENF-I18N-001"],
      [2, "ENF-I18N-001"],
      [3, "ENF-I18N-001"],
      [4, "ENF-I18N-001"],
      [5, "ENF-I18N-001"],
      [6, "ENF-I18N-001"],
    ]);
  });

  test("enf_i18n_001_lint_accepts_keys_empty_text_and_codes_through_variables", () => {
    expect(lint("a.textContent = ''; el('p', { text: t('k') }); el('code', { text: error.code }); a.textContent = `${n}`;")).toEqual([]);
  });
});
