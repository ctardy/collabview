// Lint de l'interface, sur l'arbre syntaxique TypeScript (aucune
// dépendance de plus que `typescript`).
//  - ENF-UIS-003 : innerHTML, outerHTML, insertAdjacentHTML (et les autres
//    entrées de HTML brut, voir HTML_SINKS), document.write/writeln, eval,
//    Function, setTimeout/setInterval avec une chaîne, attribut d'événement
//    `on…` posé par setAttribute. Les noms interdits sont refusés partout,
//    pas seulement à l'appel : accès indirects (`a["innerHTML"]`,
//    `Reflect.set(a, "innerHTML", x)`, `Object.assign(a, { innerHTML })`,
//    `window.eval`, `const e = eval`). Un nom calculé à l'exécution reste
//    hors de portée d'un lint statique : la CSP (ENF-UIS-001) est le garde.
//  - ENF-I18N-001 : aucun texte affiché en dur : littéral non vide affecté
//    à textContent/innerText, passé en `text:` à `el()`, ou en valeur des
//    attributs aria-label, aria-description, title, placeholder, alt.
// Les fichiers de test (`*.test.ts`) et les types générés sont exclus.
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const HTML_SINKS = new Set([
  "innerHTML",
  "outerHTML",
  "insertAdjacentHTML",
  "srcdoc",
  "createContextualFragment",
  "parseFromString",
  "setHTMLUnsafe",
  "parseHTMLUnsafe",
]);
const EVAL_NAMES = new Set(["eval", "Function"]);
const TEXT_PROPS = new Set(["textContent", "innerText"]);
const TEXT_ATTRS = new Set(["aria-label", "aria-description", "title", "placeholder", "alt"]);

function isText(node) {
  return (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) && node.text.trim() !== "";
}

function isTemplateWithText(node) {
  return ts.isTemplateExpression(node) && [node.head, ...node.templateSpans.map((s) => s.literal)].some((p) => /[\p{L}]/u.test(p.text));
}

function displaysText(node) {
  return isText(node) || isTemplateWithText(node);
}

/** Violations d'un fichier source : `{ line, rule, message }`. */
export function lintSource(fileName, text) {
  const sf = ts.createSourceFile(fileName, text, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TS);
  const out = [];
  const report = (node, rule, message) => {
    const { line } = sf.getLineAndCharacterOfPosition(node.getStart(sf));
    out.push({ line: line + 1, rule, message });
  };
  const visit = (node) => {
    // Nom interdit partout : identifiant (accès, clé d'objet, référence)
    // ou chaîne (accès indexé, Reflect, clé entre guillemets).
    if ((ts.isIdentifier(node) || ts.isStringLiteralLike(node)) && (HTML_SINKS.has(node.text) || EVAL_NAMES.has(node.text))) {
      report(node, "ENF-UIS-003", `${node.text} interdit`);
    }
    if (ts.isCallExpression(node)) {
      const callee = node.expression;
      const receiver = ts.isPropertyAccessExpression(callee) ? callee.expression : undefined;
      if (
        receiver !== undefined &&
        ts.isPropertyAccessExpression(callee) &&
        (callee.name.text === "write" || callee.name.text === "writeln") &&
        ((ts.isIdentifier(receiver) && receiver.text === "document") ||
          (ts.isPropertyAccessExpression(receiver) && receiver.name.text === "document"))
      ) {
        report(node, "ENF-UIS-003", `document.${callee.name.text} interdit`);
      }
      const name = ts.isIdentifier(callee) ? callee.text : ts.isPropertyAccessExpression(callee) ? callee.name.text : "";
      const first = node.arguments[0];
      if ((name === "setTimeout" || name === "setInterval") && first !== undefined && (ts.isStringLiteralLike(first) || ts.isTemplateExpression(first))) {
        report(node, "ENF-UIS-003", `${name} avec une chaîne interdit`);
      }
      if (name === "setAttribute" && first !== undefined && ts.isStringLiteralLike(first)) {
        const attr = first.text.toLowerCase();
        if (attr.startsWith("on")) report(node, "ENF-UIS-003", `attribut ${attr} interdit`);
        const value = node.arguments[1];
        if (TEXT_ATTRS.has(attr) && value !== undefined && displaysText(value)) {
          report(node, "ENF-I18N-001", `texte en dur dans ${attr}`);
        }
      }
    }
    if (
      ts.isBinaryExpression(node) &&
      node.operatorToken.kind === ts.SyntaxKind.EqualsToken &&
      ts.isPropertyAccessExpression(node.left) &&
      TEXT_PROPS.has(node.left.name.text) &&
      displaysText(node.right)
    ) {
      report(node, "ENF-I18N-001", `texte en dur affecté à ${node.left.name.text}`);
    }
    if (ts.isPropertyAssignment(node) && ts.isIdentifier(node.name)) {
      const key = node.name.text;
      if (key === "text" && displaysText(node.initializer)) report(node, "ENF-I18N-001", "texte en dur passé en `text`");
      if (TEXT_ATTRS.has(key) && displaysText(node.initializer)) report(node, "ENF-I18N-001", `texte en dur dans ${key}`);
    }
    if (ts.isPropertyAssignment(node) && ts.isStringLiteral(node.name) && TEXT_ATTRS.has(node.name.text) && displaysText(node.initializer)) {
      report(node, "ENF-I18N-001", `texte en dur dans ${node.name.text}`);
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return out;
}

function* sources(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name !== "generated") yield* sources(path);
    } else if (entry.name.endsWith(".ts") && !entry.name.endsWith(".test.ts") && !entry.name.endsWith(".d.ts")) {
      yield path;
    }
  }
}

/** Lint de tout `src` ; rend le nombre de violations. */
export function lintTree(srcDir) {
  let count = 0;
  for (const path of sources(srcDir)) {
    for (const v of lintSource(path, readFileSync(path, "utf8"))) {
      count += 1;
      console.error(`${relative(process.cwd(), path).split(sep).join("/")}:${v.line} [${v.rule}] ${v.message}`);
    }
  }
  return count;
}

if (process.argv[1] !== undefined && fileURLToPath(import.meta.url) === process.argv[1]) {
  const src = fileURLToPath(new URL("../src", import.meta.url));
  const count = lintTree(src);
  if (count > 0) {
    console.error(`lint-ui : ${count} violation(s)`);
    process.exit(1);
  }
  console.log("lint-ui : aucune violation");
}
