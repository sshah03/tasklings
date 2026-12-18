// Building DOM elements: the one primitive every view uses. Text only ever
// goes in as text nodes; markup only from the mascot renderer.

export type Child = Node | string | null | false | undefined;

/** An element with attributes (functions become event listeners) and children. */
export function h(tag: string, attrs: Record<string, string | boolean | ((e: Event) => void)> = {}, ...children: Child[]): HTMLElement {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (typeof value === "function") el.addEventListener(key.replace(/^on/, ""), value as EventListener);
    else if (value === true) el.setAttribute(key, "");
    else if (value !== false) el.setAttribute(key, value);
  }
  for (const child of children) {
    if (child === null || child === undefined || child === false) continue;
    el.append(child);
  }
  return el;
}

/** Trusted SVG from the mascot renderer (looks are checked against fixed lists). */
export function svg(markup: string): HTMLElement {
  const holder = document.createElement("span");
  holder.style.display = "contents";
  holder.innerHTML = markup;
  return holder;
}
