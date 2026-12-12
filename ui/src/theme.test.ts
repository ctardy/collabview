// ENF-THM-001 : thèmes clair et sombre, contraste AA vérifié sur les jetons.
import { describe, expect, test } from "vitest";
import css from "./styles/app.css?raw";
import { applyTheme, resolveTheme } from "./theme";

function tokens(selector: string): Record<string, string> {
  const start = css.indexOf(`${selector} {`);
  if (start === -1) throw new Error(`bloc ${selector} absent`);
  const block = css.slice(start, css.indexOf("}", start));
  const out: Record<string, string> = {};
  for (const m of block.matchAll(/--([\w-]+):\s*(#[0-9a-f]{6});/gi)) out[m[1] ?? ""] = m[2] ?? "";
  return out;
}

function luminance(hex: string): number {
  const c = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
  const [r, g, b] = c.map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
  return (hi + 0.05) / (lo + 0.05);
}

const THEMES = { light: tokens(":root"), dark: tokens(':root[data-theme="dark"]') };
const TEXT = ["fg", "muted", "accent", "ok", "info", "warn", "error"];

describe("ENF-THM-001", () => {
  test("enf_thm_001_contrast_helper_matches_known_values", () => {
    expect(contrast("#000000", "#ffffff")).toBeCloseTo(21, 5);
    expect(contrast("#767676", "#ffffff")).toBeGreaterThanOrEqual(4.5);
  });

  for (const [name, t] of Object.entries(THEMES)) {
    test(`enf_thm_001_${name}_text_tokens_reach_aa_on_background_and_surface`, () => {
      for (const key of TEXT) {
        for (const bg of ["bg", "surface"]) {
          const ratio = contrast(t[key] ?? "", t[bg] ?? "");
          expect(ratio, `${name} ${key}/${bg}`).toBeGreaterThanOrEqual(4.5);
        }
      }
      expect(contrast(t["accent-fg"] ?? "", t["accent"] ?? "")).toBeGreaterThanOrEqual(4.5);
    });

    test(`enf_thm_001_${name}_borders_and_focus_reach_3_to_1`, () => {
      for (const key of ["border", "focus"]) {
        expect(contrast(t[key] ?? "", t["bg"] ?? ""), `${name} ${key}`).toBeGreaterThanOrEqual(3);
        expect(contrast(t[key] ?? "", t["surface"] ?? ""), `${name} ${key}`).toBeGreaterThanOrEqual(3);
      }
    });
  }

  test("enf_thm_001_system_theme_is_followed_and_choice_overrides_it", () => {
    expect(resolveTheme("system", true)).toBe("dark");
    expect(resolveTheme("system", false)).toBe("light");
    expect(resolveTheme("light", true)).toBe("light");
    let listener: (() => void) | undefined;
    const media = {
      matches: false,
      addEventListener: (_: string, l: () => void) => (listener = l),
      removeEventListener: () => (listener = undefined),
    } as unknown as MediaQueryList;
    const root = document.createElement("html");
    const stop = applyTheme(root, "system", media);
    expect(root.dataset["theme"]).toBe("light");
    (media as { matches: boolean }).matches = true;
    listener?.();
    expect(root.dataset["theme"]).toBe("dark");
    stop();
    expect(listener).toBeUndefined();
  });
});

describe("ENF-ACC-004", () => {
  test("enf_acc_004_reduced_motion_disables_animations_and_transitions", () => {
    const m = css.match(/@media \(prefers-reduced-motion: reduce\) \{([\s\S]*)\}\s*$/);
    expect(m).not.toBeNull();
    expect(m?.[1]).toMatch(/animation: none !important/);
    expect(m?.[1]).toMatch(/transition: none !important/);
  });

  test("enf_acc_004_focus_is_always_visible", () => {
    expect(css).toMatch(/:focus-visible \{\s*outline: [^;]*solid var\(--focus\)/);
    expect(css).not.toMatch(/:focus-visible \{\s*outline: (none|0)\s*;/);
  });
});

describe("ENF-ACC-005", () => {
  test("enf_acc_005_layout_has_no_fixed_pixel_width_that_breaks_reflow", () => {
    // Largeurs en px interdites hors 1px (texte masqué) : zoom 200 % et 320 px.
    const widths = [...css.matchAll(/(?:^|[\s;{])(?:min-|max-)?width:\s*([^;]+);/g)].map((m) => m[1] ?? "");
    for (const w of widths) expect(w, w).not.toMatch(/\b(?!1px)\d+px\b/);
    expect(css).toMatch(/flex-wrap: wrap/);
  });
});
