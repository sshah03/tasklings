// Home: what the main area shows when no terminal is open. A folder to open
// Claude Code in, then the library (or, before there is one, the sessions
// worth hatching), and the tools Tasklings needs when one is missing.

import { defaultLook, safeLook } from "../common/mascot.js";
import type { Importable, Methods, Place, RunRecord, RunResult, SessionEntry, SharedRow, StatusResult, TasklingRow, Tool } from "../common/protocol.js";
import type { Daemon } from "../rpc.js";
import { h } from "./elements.js";
import { mascot } from "./look.js";
import { folderName, sharedView } from "./shared.js";
import { desktop } from "./shell.js";

/** What to do about a missing tool, in one line. */
const INSTALL: Record<string, string> = {
  claude: "Install Claude Code, then check again.",
  tmux: "Install it with: brew install tmux, then check again.",
  git: "Install it with: xcode-select --install, then check again.",
};

/** How a run went, in words. */
export const RESULT: Record<RunResult, string> = {
  running: "Running",
  published: "Published",
  failed: "Didn't start",
  done: "Done",
  stopped: "Stopped",
  ended: "Ended unpublished",
};

/** How often to ask whether the tool check has finished. */
const POLL_MS = 500;

/** What Claude Code counted, in dollars. */
export function dollars(usd: number): string {
  return usd > 0 && usd < 0.01 ? "under $0.01" : `$${usd.toFixed(2)}`;
}

/** How long ago, in words: "2h ago", "3d ago". */
export function ago(ms: number): string {
  const minutes = Math.floor((Date.now() - ms) / 60000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${hours}h ago` : `${Math.floor(hours / 24)}d ago`;
}

/** "2 of 3 published" (or done, for a taskling that works in a folder), or
 * that there were none, over the stats' window. */
export function recentRuns(stats: { days: number; total: number; published: number; done: number }, place: Place = "repo"): string {
  if (!stats.total) return `No runs in ${stats.days} days`;
  return place === "folder" ? `${stats.done} of ${stats.total} done` : `${stats.published} of ${stats.total} published`;
}

export function lastRun(last: RunRecord | null, place: Place = "repo"): string {
  if (!last) return "Never run";
  // A folder run has nothing to publish.
  const result = place === "folder" && last.result === "ended" ? "Ended" : RESULT[last.result];
  return `${result} · ${ago(last.started_ms)}`;
}

export interface HomeActions {
  /** Starts Claude Code in `cwd`; rejects with why it couldn't. */
  open(cwd: string): Promise<void>;
  showTaskling(name: string): void;
  /** Opens the taskling's Run form. */
  run(name: string): void;
  hatch(session: SessionEntry): void;
  /** Brings in a Claude Code session Tasklings didn't host, then hatches it. */
  hatchOutside(id: string): Promise<void>;
}

/** Sessions from Claude Code's history Home offers. */
const OUTSIDE_SHOWN = 6;

export class Home {
  private cwd: string | null = null;
  private error: string | null = null;
  private opening = false;
  private status: StatusResult | null = null;
  private dead = false;
  private timer: number | undefined;
  private folders: string[] = [];
  private library: TasklingRow[] = [];
  private candidates: SessionEntry[] = [];
  private shownKey = "";
  /** Claude Code sessions Tasklings didn't host; null until listed. */
  private outside: Importable[] | null = null;
  private outsideError: string | null = null;
  /** Whose earlier sessions are shown, when both agents have some. */
  private outsideFrom: "claude" | "codex" = "claude";
  /** Codex's sessions: being listed (it starts Codex), or why they couldn't be. */
  private codex: { listing: boolean; error: string | null } = { listing: false, error: null };
  private bringing: string | null = null;

  /** Recipes the user's repositories share, and the one being looked over. */
  private shared: SharedRow[] = [];
  private sharedError: string | null = null;
  private looking: { got: Methods["share.get"]["result"]; adding: boolean; error: string | null } | null = null;

  constructor(
    private root: HTMLElement,
    private daemon: Daemon,
    private actions: HomeActions,
  ) {
    void this.poll();
    void this.listOutside();
    void this.listShared();
    // Back from a `git pull` in another window, perhaps.
    window.addEventListener("focus", this.listShared);
  }

  private listShared = async (): Promise<void> => {
    let shared: SharedRow[] = [];
    let problem: string | null = null;
    try {
      shared = (await this.daemon.call("share.list", {})).shared;
    } catch (error) {
      problem = (error as Error).message;
    }
    // Redrawn only when something changed: a redraw takes focus away.
    if (this.dead || (JSON.stringify(shared) === JSON.stringify(this.shared) && problem === this.sharedError)) return;
    this.shared = shared;
    this.sharedError = problem;
    this.render();
  };

  private async look(row: { repo: string; name: string }): Promise<void> {
    try {
      const got = await this.daemon.call("share.get", { repo: row.repo, name: row.name });
      this.looking = { got, adding: false, error: null };
      this.sharedError = null;
    } catch (error) {
      this.sharedError = (error as Error).message;
    }
    if (this.dead) return;
    this.render();
    if (this.looking) this.root.querySelector(".page")?.scrollTo(0, 0);
  }

  private async addShared(): Promise<void> {
    const looking = this.looking;
    if (!looking || looking.adding) return;
    looking.adding = true;
    looking.error = null;
    this.render();
    const { repo, text, taskling } = looking.got;
    try {
      await this.daemon.call("share.add", { repo, name: taskling.name, text });
    } catch (error) {
      looking.adding = false;
      looking.error = (error as Error).message;
      if (!this.dead) this.render();
      return;
    }
    if (!this.dead) this.actions.showTaskling(taskling.name);
  }

  /** Lists by folder and date only; nothing is read until one is picked. Asks again while Codex's are being listed. */
  private async listOutside(): Promise<void> {
    try {
      const got = await this.daemon.call("session.importable", {});
      this.outside = got.sessions;
      this.codex = got.codex;
    } catch (error) {
      this.outsideError = (error as Error).message;
    }
    if (this.dead) return;
    this.render();
    if (this.codex.listing) window.setTimeout(() => void this.listOutside(), POLL_MS);
  }

  private bring(id: string): void {
    if (this.bringing) return;
    this.bringing = id;
    this.outsideError = null;
    this.render();
    this.actions
      .hatchOutside(id)
      .catch((error: Error) => {
        this.outsideError = error.message;
        this.bringing = null;
        if (!this.dead) this.render();
      });
  }

  /** What changed elsewhere: folders terminals ran in (newest first), the
   * library, and sessions worth hatching. */
  update(folders: string[], library: TasklingRow[], candidates: SessionEntry[]): void {
    // Only when something shown changed: a redraw takes keyboard focus away.
    const key = JSON.stringify([folders, library, candidates.map((c) => [c.id, c.title, c.turns, c.cwd])]);
    if (key === this.shownKey) return;
    this.shownKey = key;
    this.folders = folders;
    this.library = library;
    this.candidates = candidates;
    this.render();
    void this.listShared();
  }

  dispose(): void {
    this.dead = true;
    window.removeEventListener("focus", this.listShared);
    clearTimeout(this.timer);
  }

  /** ⌘T: the folder field. */
  focus(): void {
    this.root.querySelector<HTMLInputElement>("#home-cwd")?.focus();
  }

  private async poll(): Promise<void> {
    if (this.dead) return;
    try {
      this.status = await this.daemon.call("daemon.status", {});
    } catch {
      // The connection's own handler says what happened.
      return;
    }
    if (this.dead) return;
    this.render();
    if (this.status.tools === null) this.timer = window.setTimeout(() => void this.poll(), POLL_MS);
  }

  private async checkAgain(): Promise<void> {
    await this.daemon.call("daemon.check", {});
    if (this.status) this.status = { ...this.status, tools: null };
    this.render();
    void this.poll();
    // It lists Codex's sessions again too.
    void this.listOutside();
  }

  private start(cwd: string): void {
    const folder = cwd.trim();
    if (!folder || this.opening) return;
    this.opening = true;
    this.error = null;
    this.render();
    this.actions
      .open(folder)
      .catch((error: Error) => {
        this.error = error.message;
      })
      .finally(() => {
        this.opening = false;
        if (!this.dead) this.render();
      });
  }

  private render(): void {
    if (this.dead) return;
    if (this.looking) {
      const scrolled = this.root.querySelector(".page")?.scrollTop ?? 0;
      const leave = () => ((this.looking = null), this.render());
      this.root.replaceChildren(
        h("div", { class: "bar" }, h("button", { class: "link", type: "button", onclick: leave }, "Tasklings"), h("span", { class: "c3" }, "/"), h("h1", {}, this.looking.got.taskling.name), h("span", { class: "grow" })),
        h("div", { class: "page" }, sharedView(this.looking.got, this.looking, { add: () => void this.addShared(), cancel: leave })),
      );
      this.root.querySelector(".page")!.scrollTop = scrolled;
      return;
    }
    const typing = document.activeElement?.id === "home-cwd";
    const tools = this.status?.tools ?? null;
    const missing = (tools ?? []).filter((t) => t.required && t.version === null);
    const settingsProblem = this.status?.claude_settings ?? null;
    const urgent = missing.length > 0 || settingsProblem !== null;
    const empty = this.library.length === 0;
    this.root.replaceChildren(
      h(
        "div",
        { class: "bar" },
        h("h1", {}, "Tasklings"),
        empty ? null : h("span", { class: "meta" }, String(this.library.length)),
        h("span", { class: "grow" }),
      ),
      h(
        "div",
        { class: "page" },
        h(
          "div",
          { class: "detail home" },
          urgent ? this.toolsSection(tools, settingsProblem, true) : null,
          this.openSection(missing.map((t) => t.name)),
          empty ? this.hatchSection() : this.librarySection(),
          this.sharedSection(),
          this.outsideSection(),
          // Before there is a library, show what was found; after, only a problem.
          !urgent && empty ? this.toolsSection(tools, null, false) : null,
        ),
      ),
    );
    if (typing) this.focus();
  }

  /** `blocked`: required tools that are missing (a terminal can't open
   * without them, so the button says so instead of failing). */
  private openSection(blocked: string[]): HTMLElement {
    const value = this.cwd ?? this.folders[0] ?? "";
    const input = Object.assign(
      h("input", {
        type: "text",
        id: "home-cwd",
        "aria-label": "Folder to open Claude Code in",
        placeholder: "Folder, e.g. ~/code/project",
        spellcheck: "false",
        oninput: (e) => (this.cwd = (e.target as HTMLInputElement).value),
        onkeydown: (e) => {
          if ((e as KeyboardEvent).key === "Enter" && blocked.length === 0) this.start((e.target as HTMLInputElement).value);
        },
      }),
      { value },
    );
    return h(
      "section",
      {},
      h("h2", {}, "Open Claude Code in"),
      h(
        "div",
        { class: "newterm wide" },
        input,
        h(
          "button",
          { class: "btn primary", type: "button", id: "home-open", disabled: this.opening || blocked.length > 0, onclick: () => this.start(input.value) },
          this.opening ? "Opening…" : "Open terminal",
          // A browser tab keeps ⌘T for itself.
          desktop() ? h("kbd", {}, "⌘T") : null,
        ),
      ),
      this.folders.length
        ? h(
            "div",
            { class: "chips", role: "group", "aria-label": "Recent folders" },
            h("span", { class: "c3" }, "Recent:"),
            ...this.folders.map((folder) =>
              h("button", { class: "link", type: "button", title: folder, onclick: () => this.start(folder) }, folder.split("/").filter(Boolean).pop() ?? folder),
            ),
          )
        : null,
      blocked.length ? h("p", { class: "flat c3", id: "open-blocked" }, `Install ${blocked.join(" and ")} first (above), then Check again.`) : null,
      this.error ? h("p", { class: "note bad", role: "alert" }, this.error) : null,
    );
  }

  private librarySection(): HTMLElement {
    const rows = this.library.map((t) => {
      const open = () => this.actions.showTaskling(t.name);
      if ("problem" in t) {
        return h(
          "tr",
          { class: "click", tabindex: "0", "data-name": t.name, onclick: open, onkeydown: (e) => (e as KeyboardEvent).key === "Enter" && open() },
          h("td", { class: "sp" }, mascot(defaultLook(t.name), "mini")),
          h("td", {}, h("div", { class: "nm" }, t.name), h("div", { class: "job bad" }, "Doesn't load: open it to see why")),
          h("td", {}),
          h("td", {}),
          h("td", {}),
        );
      }
      const look = t.look ? safeLook(t.look, defaultLook(t.name)) : defaultLook(t.name);
      return h(
        "tr",
        { class: "click", tabindex: "0", "data-name": t.name, onclick: open, onkeydown: (e) => (e as KeyboardEvent).key === "Enter" && e.target === e.currentTarget && open() },
        h("td", { class: "sp" }, mascot(look, "mini")),
        h("td", {}, h("div", { class: "nm" }, t.name, t.paused ? h("span", { class: "c3 tag" }, "Paused") : null), h("div", { class: "job" }, t.description)),
        h("td", { class: "c2 hide-sm" }, recentRuns(t.stats, t.place)),
        h("td", { class: "c2 hide-sm" }, lastRun(t.stats.last, t.place)),
        h(
          "td",
          { class: "act" },
          h(
            "button",
            {
              class: "btn rowact",
              type: "button",
              disabled: t.paused || t.engine === "codex",
              title: t.paused ? "Paused: resume it to run it" : false,
              onclick: (e) => {
                e.stopPropagation();
                this.actions.run(t.name);
              },
            },
            "Run",
          ),
        ),
      );
    });
    return h(
      "section",
      {},
      h("h2", {}, "Your tasklings"),
      h(
        "div",
        { class: "tbl" },
        h(
          "table",
          { class: "lib" },
          h("thead", {}, h("tr", {}, h("th", {}), h("th", {}, "Taskling"), h("th", { class: "hide-sm" }, "Last 30 days"), h("th", { class: "hide-sm" }, "Last run"), h("th", {}))),
          h("tbody", {}, ...rows),
        ),
      ),
    );
  }

  /** What the user's repositories share that the library doesn't have. */
  private sharedSection(): HTMLElement | null {
    const rows = this.shared.filter((s) => "problem" in s || s.standing === "new" || s.standing === "update" || s.standing === "taken");
    if (!rows.length && !this.sharedError) return null;
    const about = (s: SharedRow) =>
      "problem" in s
        ? h("div", { class: "job bad", title: s.problem }, s.problem)
        : s.standing === "taken"
          ? h("div", { class: "job" }, "You already have another taskling or skill with this name.")
          : h("div", { class: "job" }, s.description);
    return h(
      "section",
      { id: "shared-list" },
      h("h2", {}, "Shared in your repositories"),
      this.sharedError ? h("p", { class: "note bad", role: "alert" }, this.sharedError) : null,
      h(
        "div",
        { class: "tbl" },
        h(
          "table",
          { class: "lib" },
          h(
            "tbody",
            {},
            ...rows.map((s) =>
              h(
                "tr",
                { "data-shared": s.name },
                h("td", { class: "sp" }, mascot(!("problem" in s) && s.look ? safeLook(s.look, defaultLook(s.name)) : defaultLook(s.name), "mini")),
                h("td", {}, h("div", { class: "nm" }, s.name), about(s)),
                h("td", { class: "c2 hide-sm mono where", title: s.repo }, folderName(s.repo)),
                h("td", { class: "act" }, "problem" in s || s.standing === "taken" ? null : h("button", { class: "btn", type: "button", onclick: () => void this.look(s) }, s.standing === "update" ? "See update" : "Look it over")),
              ),
            ),
          ),
        ),
      ),
    );
  }

  private hatchSection(): HTMLElement {
    if (!this.candidates.length) {
      return h(
        "section",
        {},
        h("h2", {}, "No tasklings yet"),
        h("p", { class: "flat c2" }, "Work in a terminal as usual. When a session goes well, press Hatch a Taskling (⇧⌘H) to make it repeatable."),
      );
    }
    return h(
      "section",
      {},
      h("h2", {}, "Hatch from a recent session"),
      h("p", { class: "c2 lede" }, "Pick a session you'd like to repeat."),
      h(
        "div",
        { class: "tbl" },
        h(
          "table",
          { class: "lib" },
          h(
            "tbody",
            {},
            ...this.candidates.map((s) =>
              h(
                "tr",
                {},
                h("td", {}, h("div", { class: "nm" }, s.title ?? "Untitled session"), h("div", { class: "job" }, `${s.cwd?.split("/").filter(Boolean).pop() ?? ""} · ${s.turns === 1 ? "1 turn" : `${s.turns} turns`}`)),
                h("td", { class: "c2 hide-sm" }, s.started_ms ? ago(s.started_ms) : ""),
                h("td", { class: "act" }, h("button", { class: "btn", type: "button", "data-hatch": s.id, onclick: () => this.actions.hatch(s) }, "Hatch")),
              ),
            ),
          ),
        ),
      ),
    );
  }

  private outsideSection(): HTMLElement | null {
    const all = this.outside ?? [];
    if (!all.length && !this.outsideError && !this.codex.error) return null;
    // Each agent's newest: one used a lot lately doesn't hide the other.
    const has = { claude: all.some((s) => s.from === "claude"), codex: all.some((s) => s.from === "codex") };
    const from = has[this.outsideFrom] ? this.outsideFrom : has.claude ? "claude" : "codex";
    const list = all.filter((s) => s.from === from).slice(0, OUTSIDE_SHOWN);
    const size = (bytes: number) => (bytes < 1024 * 1024 ? `${Math.max(1, Math.round(bytes / 1024))} KB` : `${(bytes / (1024 * 1024)).toFixed(1)} MB`);
    const pick = (which: "claude" | "codex", label: string) =>
      h("button", { type: "button", "data-from": which, "aria-pressed": String(from === which), onclick: () => ((this.outsideFrom = which), this.render()) }, label);
    const agents = has.claude && has.codex ? "Claude Code or Codex" : has.codex ? "Codex" : "Claude Code";
    return h(
      "section",
      { id: "outside" },
      h("div", { class: "outside-head" }, h("h2", {}, "Earlier sessions"), has.claude && has.codex ? h("div", { class: "seg", role: "group", "aria-label": "Agent" }, pick("claude", "Claude Code"), pick("codex", "Codex")) : null),
      h("p", { class: "c2 lede" }, `Ones you ran in ${agents} yourself, outside Tasklings. Hatch one to make it a taskling; nothing is read until you do.${this.codex.listing ? " Looking for Codex sessions…" : ""}`),
      this.outsideError ? h("p", { class: "note bad", role: "alert" }, this.outsideError) : null,
      this.codex.error ? h("p", { class: "note c2", id: "codex-error" }, `Codex sessions couldn't be listed: ${this.codex.error}`) : null,
      h(
        "div",
        { class: "tbl" },
        h(
          "table",
          { class: "lib" },
          h(
            "tbody",
            {},
            ...list.map((s) =>
              h(
                "tr",
                {},
                h("td", { class: "mono" }, s.folder, s.error ? h("div", { class: "job bad" }, s.error) : null),
                h("td", { class: "c2 hide-sm" }, ago(s.modified_ms)),
                h("td", { class: "c3 hide-sm num" }, s.bytes === null ? "" : size(s.bytes)),
                h(
                  "td",
                  { class: "act" },
                  h("button", { class: "btn", type: "button", "data-import": s.id, disabled: this.bringing !== null, onclick: () => this.bring(s.id) }, this.bringing === s.id || s.importing ? "Reading…" : "Hatch"),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  private toolsSection(tools: Tool[] | null, settingsProblem: { path: string; problem: string } | null, urgent: boolean): HTMLElement {
    const row = (t: Tool) =>
      h(
        "tr",
        {},
        h("td", { class: "mono" }, t.name),
        t.version !== null
          ? h("td", { class: "c2" }, h("span", { class: "ok", "aria-label": "found" }, "✓ "), t.version)
          : h("td", { class: t.required ? "bad" : "c3" }, t.required ? "Missing" : "Not installed"),
        h("td", { class: "c3" }, t.version === null ? (t.required ? (INSTALL[t.name] ?? "Required.") : (t.why ?? "")) : ""),
      );
    // Something blocks: only what does comes first; the tools that are fine
    // fold away.
    const blocking = (t: Tool) => t.required && t.version === null;
    const rows = (tools ?? []).filter((t) => !urgent || blocking(t)).map(row);
    const fine = urgent ? (tools ?? []).filter((t) => !blocking(t)) : [];
    if (settingsProblem) {
      rows.push(h("tr", {}, h("td", { class: "mono" }, "settings"), h("td", { class: "bad" }, "Runs blocked"), h("td", { class: "c3" }, `${settingsProblem.path} ${settingsProblem.problem}.`)));
    }
    const pending = tools === null;
    return h(
      "section",
      { class: urgent ? "tools urgent" : "tools", id: "tools" },
      h(
        "h2",
        {},
        urgent ? "Tasklings needs these first" : "Tools",
        h("span", { class: "grow" }),
        h("button", { class: "link", type: "button", id: "check-again", disabled: pending, onclick: () => void this.checkAgain() }, "Check again"),
      ),
      pending && !settingsProblem ? h("p", { class: "flat c3" }, "Checking…") : h("table", { class: "tools" }, h("tbody", {}, ...rows)),
      fine.length ? h("details", { class: "fine" }, h("summary", { class: "c3" }, `${fine.length} other tools`), h("table", { class: "tools" }, h("tbody", {}, ...fine.map(row)))) : null,
      // Tasklings looks where your login shell looked when it started.
      urgent && !pending
        ? h("p", { class: "flat c3" }, "Still missing after installing? Tasklings keeps the PATH it started with. Run tasklings stop, then open it again.")
        : null,
    );
  }
}
