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

/** A message from the daemon, shown by itself: it's written to follow
 * "error:" in a terminal, so here it gets a capital and a full stop. A
 * command or `name` (a taskling's) at its start stays as it is. */
export function sentence(text: string, name = ""): string {
  const first = /^[a-z]+(?=[\s'])/.exec(text)?.[0];
  const said = first && ![name, "git", "gh", "tmux"].includes(first) ? text.charAt(0).toUpperCase() + text.slice(1) : text;
  return /[\w)”"]$/.test(said) && !said.includes("\n") && !/\/\S*$/.test(said) ? `${said}.` : said;
}

/** Trusted SVG from the mascot renderer (looks are checked against fixed lists). */
export function svg(markup: string): HTMLElement {
  const holder = document.createElement("span");
  holder.style.display = "contents";
  holder.innerHTML = markup;
  return holder;
}

/** A box for one paragraph, as tall as its text and growing as it's typed:
 * line breaks become spaces, and Enter is done (`enter`) rather than a new
 * line. */
export function paragraph(value: string, attrs: Parameters<typeof h>[1], set: (text: string) => void, enter: () => void = () => {}): HTMLTextAreaElement {
  const box = h("textarea", { class: "step-edit", rows: "1", ...attrs }) as HTMLTextAreaElement;
  box.value = value;
  const fit = () => {
    box.style.height = "auto";
    box.style.height = `${box.scrollHeight + 2}px`;
  };
  box.addEventListener("input", () => {
    set(box.value.replace(/\s*\n\s*/g, " "));
    fit();
  });
  box.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.isComposing) {
      e.preventDefault();
      enter();
    }
  });
  // Sized once it's on the page: focused at once when opened, or in the
  // next frame when the page is rebuilt around it.
  box.addEventListener("focus", fit);
  requestAnimationFrame(fit);
  return box;
}

/** A unified patch, its added and removed lines coloured and git's own
 * lines dimmed. */
export function patchLines(patch: string): (HTMLElement | string)[] {
  return patch.split(/(?<=\n)/).map((line) =>
    line.startsWith("+++") || line.startsWith("---") || line.startsWith("diff --git") || line.startsWith("index ") || line.startsWith("@@")
      ? h("span", { class: "k" }, line)
      : line.startsWith("+")
        ? h("span", { class: "a" }, line)
        : line.startsWith("-")
          ? h("span", { class: "d" }, line)
          : line,
  );
}
