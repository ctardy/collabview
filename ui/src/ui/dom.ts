// Construction du DOM sans HTML (ENF-UIS-003) : le texte passe par
// `textContent` uniquement ; aucun attribut d'événement (`on…`) ni `style`.

export interface ElOptions {
  className?: string;
  text?: string;
  attrs?: Readonly<Record<string, string>>;
}

const FORBIDDEN_ATTR = /^(on|style$|srcdoc$)/i;

export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  options: ElOptions = {},
  children: readonly Node[] = [],
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (options.className !== undefined) node.className = options.className;
  if (options.text !== undefined) node.textContent = options.text;
  for (const [name, value] of Object.entries(options.attrs ?? {})) {
    if (FORBIDDEN_ATTR.test(name)) throw new Error(`attribut interdit : ${name}`);
    node.setAttribute(name, value);
  }
  node.append(...children);
  return node;
}
