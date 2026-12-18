// The Settings sheet: appearance only (theme, mascots), saved by the daemon
// so it survives the web origin's port changing on every start.

import type { Settings, StatusResult } from "../common/protocol.js";
import type { Daemon } from "../rpc.js";
import { h } from "./elements.js";

const THEMES: [Settings["theme"], string][] = [
  ["system", "System"],
  ["light", "Light"],
  ["dark", "Dark"],
];

/** Shows `settings` on the page. */
export function apply(settings: Settings): void {
  if (settings.theme === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = settings.theme;
  document.body.classList.toggle("no-mascots", !settings.mascots);
}

export class SettingsSheet {
  private dialog = h("dialog", { class: "sheet", id: "settings", "aria-label": "Settings" }) as HTMLDialogElement;
  private settings: Settings | null = null;
  private status: StatusResult | null = null;
  private error: string | null = null;

  constructor(
    private daemon: Daemon,
    /** A settings file that doesn't parse, say: told once, at load. */
    private say: (text: string) => void,
  ) {
    document.body.append(this.dialog);
  }

  /** Loads and shows the saved settings (at start). */
  async load(): Promise<void> {
    try {
      this.settings = (await this.daemon.call("settings.get", {})).settings;
      apply(this.settings);
    } catch (error) {
      this.error = (error as Error).message;
      this.say(`Settings: ${this.error}`);
    }
  }

  async open(): Promise<void> {
    if (this.dialog.open) return;
    this.status = await this.daemon.call("daemon.status", {}).catch(() => null);
    this.render();
    this.dialog.showModal();
  }

  private change(patch: Partial<Settings>): void {
    this.daemon
      .call("settings.set", { settings: patch })
      .then(({ settings }) => {
        this.settings = settings;
        this.error = null;
        apply(settings);
      })
      .catch((error: Error) => {
        this.error = error.message;
      })
      .finally(() => this.render());
  }

  private render(): void {
    const s = this.settings;
    const claude = this.status?.tools?.find((t) => t.name === "claude")?.version;
    this.dialog.replaceChildren(
      h("header", {}, "Settings", h("span", { class: "grow" }), h("button", { class: "btn", type: "button", id: "close-settings", onclick: () => this.dialog.close() }, "Done")),
      h(
        "div",
        { class: "body" },
        this.error ? h("p", { class: "note bad flat", role: "alert" }, this.error) : null,
        h(
          "div",
          { class: "row" },
          h("span", {}, "Theme"),
          h(
            "span",
            { class: "seg", role: "group", "aria-label": "Theme" },
            ...THEMES.map(([theme, label]) =>
              h("button", { type: "button", "data-theme": theme, "aria-pressed": String(s?.theme === theme), disabled: !s, onclick: () => this.change({ theme }) }, label),
            ),
          ),
        ),
        h(
          "div",
          { class: "row" },
          h("span", {}, "Mascots"),
          h(
            "label",
            { class: "check" },
            Object.assign(h("input", { type: "checkbox", id: "show-mascots", disabled: !s, onchange: (e) => this.change({ mascots: (e.target as HTMLInputElement).checked }) }), {
              checked: s?.mascots ?? true,
            }),
            h("span", {}, "Show mascots"),
            h("span", { class: "c3" }, "(off: a coloured dot)"),
          ),
        ),
        h(
          "div",
          { class: "facts2" },
          h("span", {}, "Tasklings"),
          h("span", {}, this.status?.build ?? "—"),
          h("span", {}, "Claude Code"),
          h("span", {}, claude ?? "not found"),
          h("span", {}, "Installed at"),
          h("span", {}, this.status?.exe ?? "—"),
        ),
      ),
    );
  }
}
