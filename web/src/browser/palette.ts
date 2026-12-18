// ⌘K: find a terminal or taskling, or do something, by typing. Only a list
// of what the app already does; nothing here exists only in the palette.

import { h } from "./elements.js";

export interface Command {
  label: string;
  /** What kind of thing it is, shown on the right. */
  hint: string;
  run(): void;
}

/** Every word typed must appear; labels that start with the text come first. */
function matches(commands: Command[], text: string): Command[] {
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  const found = commands.filter((c) => {
    const hay = `${c.label} ${c.hint}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
  const first = text.trim().toLowerCase();
  return first ? [...found.filter((c) => c.label.toLowerCase().startsWith(first)), ...found.filter((c) => !c.label.toLowerCase().startsWith(first))] : found;
}

export class Palette {
  private dialog = h("dialog", { class: "sheet palette", id: "palette", "aria-label": "Search or run" }) as HTMLDialogElement;
  // A combobox: the list is its popup, and the highlighted option is
  // announced through `aria-activedescendant` while focus stays in the field.
  private input = h("input", {
    type: "text",
    id: "palette-input",
    role: "combobox",
    "aria-controls": "palette-list",
    "aria-expanded": "true",
    "aria-autocomplete": "list",
    placeholder: "Search or run…",
    "aria-label": "Search or run",
    spellcheck: "false",
    autocomplete: "off",
  }) as HTMLInputElement;
  private list = h("ul", { role: "listbox", id: "palette-list" });
  private shown: Command[] = [];
  private index = 0;
  private commands: Command[] = [];
  /** Where focus was, to go back to (the terminal, say). */
  private before: Element | null = null;

  constructor(private build: () => Command[]) {
    this.dialog.append(this.input, this.list);
    document.body.append(this.dialog);
    this.input.addEventListener("input", () => {
      this.index = 0;
      this.render();
    });
    this.input.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const n = this.shown.length;
        if (n) this.index = (this.index + (e.key === "ArrowDown" ? 1 : n - 1)) % n;
        this.render();
      } else if (e.key === "Enter") {
        e.preventDefault();
        this.choose(this.shown[this.index]);
      }
    });
    this.dialog.addEventListener("close", () => {
      if (this.before instanceof HTMLElement && this.before.isConnected) this.before.focus();
    });
  }

  open(): void {
    if (this.dialog.open) return;
    this.before = document.activeElement;
    this.commands = this.build();
    this.input.value = "";
    this.index = 0;
    this.render();
    this.dialog.showModal();
    this.input.focus();
  }

  private choose(command: Command | undefined): void {
    if (!command) return;
    // Closed first: what it runs may move focus somewhere new.
    this.before = null;
    this.dialog.close();
    command.run();
  }

  private render(): void {
    this.shown = matches(this.commands, this.input.value);
    this.list.replaceChildren(
      ...(this.shown.length
        ? this.shown.map((c, i) =>
            h(
              "li",
              { role: "option", id: `palette-option-${i}`, "aria-selected": String(i === this.index), onclick: () => this.choose(c), onmousemove: () => i !== this.index && ((this.index = i), this.render()) },
              h("span", {}, c.label),
              h("span", { class: "hint" }, c.hint),
            ),
          )
        : [h("li", { class: "none" }, "Nothing matches.")]),
    );
    if (this.shown.length) this.input.setAttribute("aria-activedescendant", `palette-option-${this.index}`);
    else this.input.removeAttribute("aria-activedescendant");
    this.list.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
  }
}
