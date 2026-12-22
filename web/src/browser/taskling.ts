// A taskling's page: its recipe, its versions, its runs and what it exports,
// with Run (in its own worktree, in a new terminal), Edit (a direct spec
// edit, a new version), Change look, Pause, Roll back and Remove (confirmed
// inline, never with a browser dialog).

import { defaultLook, drawn, safeLook } from "../common/mascot.js";
import type { Look } from "../common/mascot.js";
import type { Automation, Browser, ExportFile, Fire, SessionEntry, When, Loosening, Methods, Place, Publish, Section, Slot, StartedBy, Taskling, Unclean, Weekday } from "../common/protocol.js";
import type { Daemon } from "../rpc.js";
import { h, paragraph, patchLines, svg } from "./elements.js";
import type { Child } from "./elements.js";
import { ago, dollars, lastRun, recentRuns, RESULT } from "./home.js";
import { lookPicks, mascot } from "./look.js";
import { inline } from "./prose.js";

type Got = Methods["taskling.get"]["result"];

/** How each publish mode reads to the user. */
const PUBLISH: Record<Publish, string> = {
  pr: "A draft pull request from the run's own branch",
  branch: "Straight onto the branch the run started from, with no pull request",
};
/** The same, for the facts strip. */
const PUBLISH_SHORT: Record<Publish, string> = { pr: "Draft pull request", branch: "Onto its starting branch" };

/** The parts of a recipe that say what its runs may do (a taskling, or a hatch's final draft). */
interface Grants {
  never: { commands: string[]; paths: string[] };
  checkpoints?: { before: string[] }[];
  publish?: Publish | null;
  place?: Place;
  tools?: { browser?: Browser; connectors?: string[] };
}

/** The sites a recipe's runs may use in the user's Chrome, as a sentence. */
export function browserText(b: Browser): string {
  const acts = b.actions === "allow" ? "Clicks, typing and scripts there don't ask." : "Clicks, typing and scripts ask each time.";
  return `Your Chrome, signed in as you, on ${b.sites.join(", ")}. Reading pages there doesn't ask; going anywhere else asks. ${acts}`;
}

/** Connector tools by connector, as people know them: "Google Calendar (list events), Gmail (search threads)". */
export function connectorsText(tools: string[]): string {
  const by = new Map<string, string[]>();
  for (const tool of tools) {
    const [server = "", name = ""] = tool.replace(/^mcp__claude_ai_/, "").split("__");
    const words = name.replace(/([a-z0-9])([A-Z])/g, "$1 $2").replace(/[_-]+/g, " ").toLowerCase();
    const key = server.replace(/_+/g, " ");
    by.set(key, [...(by.get(key) ?? []), words]);
  }
  return [...by].map(([server, names]) => `${server} (${names.join(", ")})`).join(", ");
}

/** A site as recipes list it, from whatever was typed (`https://www.x.com/home` is `x.com`). */
function siteOf(text: string): string {
  const t = text.trim();
  if (!t) return "";
  try {
    return new URL(t.includes("://") ? t : `https://${t}`).hostname.toLowerCase().replace(/^www\./, "");
  } catch {
    return t.toLowerCase();
  }
}

/** The browser section an edit saves: none without sites. */
function browserEdited(sites: string[], actions: Browser["actions"]): Browser | undefined {
  const kept = [...new Set(sites.map(siteOf).filter(Boolean))];
  return kept.length ? { sites: kept, actions } : undefined;
}

/** What a taskling's runs may do, in one table: on its page, at Hatch's last
 * step and when scheduling it. `allowed` is what a run pre-approves. */
export function permissionsTable(t: Grants, allowed: string[], mode: string | null): HTMLElement {
  const mono = (items: string[], none: string) => (items.length ? h("span", { class: "mono" }, items.join(", ")) : h("span", { class: "c3" }, none));
  const asks = (t.checkpoints ?? []).flatMap((c) => c.before);
  const row = (label: string, value: Child, title?: string) => h("tr", title ? { title } : {}, h("td", {}, label), h("td", {}, value));
  return h(
    "table",
    { class: "kv", id: "permissions" },
    h(
      "tbody",
      {},
      t.place === "folder"
        ? row("Files", "A new folder of its own, inside the folder you pick. Editing, copying, moving, deleting or downloading files anywhere else asks you first. Other programs it runs, like its own scripts, aren't checked. It runs as you.")
        : row("Files", "Its own worktree. It runs as you, so nothing else is walled off."),
      row("Pre-approved", mono(allowed, "None")),
      row("Checks first", asks.length ? h("span", {}, mono(asks, ""), h("span", { class: "c3" }, " · refused in a run on its own")) : mono([], "Nothing")),
      row("Anything else", otherwise(mode)),
      row("Never", mono([...t.never.commands, ...t.never.paths], "Nothing")),
      t.place === "folder" ? null : row("Publishes", `${PUBLISH_SHORT[t.publish ?? "pr"]}, after you approve`),
      t.tools?.browser?.sites.length
        ? row("Browser", browserText(t.tools.browser))
        : null,
      t.tools?.connectors?.length
        ? row("Connectors", `Reads from ${connectorsText(t.tools.connectors)}, signed in as you, without asking. Sending or changing anything there asks each time.`)
        : null,
      row("Tools", t.tools?.browser?.sites.length ? "Code tools and web search. Other MCP tools ask first." : "Code tools and web search. Other MCP tools ask first; no browser."),
    ),
  );
}
/** What happens to a call nothing above covers, by the Claude Code
 * permission mode runs start in, with a warning where a run on its own
 * would stop and wait, or couldn't work. */
function otherwise(mode: string | null): Child {
  const stops = (text: string) => h("span", { class: "warn", id: "mode-warning" }, text);
  switch (mode) {
    case "auto":
      return "Auto mode decides, without stopping to ask.";
    case "dontAsk":
      return "Refused, because your Claude Code mode is dontAsk.";
    case "plan":
      return stops("Your Claude Code starts in plan mode. A run can't change files until you switch, and won't run on its own.");
    case null:
      return "Your Claude Code permission mode decides.";
    default:
      return h("span", {}, "Claude Code asks you. ", stops("A run on its own would stop and wait; auto mode avoids that."));
  }
}
const STARTS: Record<Taskling["trigger"]["kind"], string> = { manual: "When you run it", schedule: "On a schedule", event: "On an event" };
const ENGINE: Record<Taskling["engine"], string> = { claude: "Claude Code", codex: "Codex", either: "Claude Code or Codex" };
/** Models to pick from: Claude Code's aliases, each its latest. */
const MODELS: [string, string][] = [["fable", "Fable"], ["opus", "Opus"], ["sonnet", "Sonnet"], ["haiku", "Haiku"]];
export const modelName = (model?: string): string => (model ? (MODELS.find(([alias]) => alias === model)?.[1] ?? model) : "Your Claude Code default");
/** A recipe's parts, as a history row names them. */
export const SECTION: Record<Section, string> = {
  description: "description",
  steps: "steps",
  done_when: "done when",
  inputs: "inputs",
  rules: "rules",
  checkpoints: "checks",
  never: "never",
  publish: "publishing",
  tools: "pre-approved tools",
  assumed: "assumptions",
  trigger: "trigger",
  engine: "agent",
  model: "model",
};
const sections = (list: Section[]) => {
  const words = list.map((s) => SECTION[s]);
  const text = words.join(", ");
  return text ? text.charAt(0).toUpperCase() + text.slice(1) : "No change to the recipe";
};
/** The same parts in a sentence: "the steps, rules and publishing". */
const sectionsInProse = (list: Section[]) => {
  const words = list.map((s) => SECTION[s]);
  if (!words.length) return "the recipe";
  return `the ${words.length > 1 ? `${words.slice(0, -1).join(", ")} and ${words[words.length - 1]}` : words[0]}`;
};
/** When a taskling can run on its own: the choice, and its fine print. */
const PLAN_ON = [
  ["once", "Once", "If Tasklings isn't open then, it runs when it's next open."],
  ["schedule", "On a schedule", "A missed time runs once when Tasklings is next open."],
  ["ci", "When CI fails", "On your pull requests, checked every 5 minutes. Runs once per commit, when your local branch is on it."],
] as const;
type PlanOn = (typeof PLAN_ON)[number][0];
/** Runs its page lists before "Show …": this week's, for a daily one. */
const RUNS_FIRST = 5;
/** The longest note a run takes (the daemon's `NOTE_MAX`). */
const NOTE_MAX = 2000;

/** `YYYY-MM-DD` for a local date. */
function isoDate(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

/** "Thu 17 Dec at 07:00". */
function onceText(once: { date: string; at: string }): string {
  const [y, m, d] = once.date.split("-").map(Number);
  const day = new Date(y!, m! - 1, d!).toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });
  return `${day} at ${once.at}`;
}
/** How a run started, when not by hand. */
const STARTED: Record<StartedBy, string> = { manual: "by hand", test: "test run", replay: "replay", schedule: "scheduled", event: "on a CI failure" };
/** Why a run wasn't clean, in a few words. */
const UNCLEAN: Record<Unclean, string> = {
  not_published: "Not published or marked done",
  stopped: "Stopped",
  sent_back: "Sent back",
  typed: "You typed in it",
  interrupted: "Interrupted",
  declined: "You declined a tool",
  redirect: "Redirected",
  refused: "Something was refused",
};

const WEEK: [Weekday, string][] = [
  ["mon", "Mon"],
  ["tue", "Tue"],
  ["wed", "Wed"],
  ["thu", "Thu"],
  ["fri", "Fri"],
  ["sat", "Sat"],
  ["sun", "Sun"],
];
const FIRED: Record<string, string> = { claimed: "Starting", started: "Started", skipped: "Skipped", failed: "Couldn't start" };

/** "weekdays at 09:00", "Mon, Thu at 07:30". */
function when(schedule: { at: string; days: Weekday[] }): string {
  const days = schedule.days;
  const weekdays = ["mon", "tue", "wed", "thu", "fri"];
  const said =
    days.length === 7
      ? "every day"
      : days.length === 5 && weekdays.every((d) => days.includes(d as Weekday))
        ? "weekdays"
        : WEEK.filter(([d]) => days.includes(d)).map(([, l]) => l).join(", ");
  return `${said} at ${schedule.at}`;
}

/** Sessions the Teach picker lists before "Show all": the recent ones are
 * the likely source. */
const PICKER_SHOWN = 12;

/** The facts strip's "Starts". */
function whenText(w: When): string {
  if ("once" in w) return `Once: ${onceText(w.once)}`;
  return "schedule" in w ? `On a schedule: ${when(w.schedule)}` : "When CI fails on your pull requests";
}

/** Where a fire happened: its slot, or its pull request. */
function fireWhere(f: Fire): string {
  if (f.slot) return slotText(f.slot);
  const commit = f.event?.match(/@([0-9a-f]{7})/)?.[1];
  return f.pr && commit ? `PR #${f.pr} at ${commit}` : "A pull request";
}

/** A slot as "Tue 18 Nov, 09:00" (its day counts from 1970-01-01). */
function slotText(slot: Slot): string {
  const date = new Date(slot.day * 86_400_000);
  const day = date.toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short", timeZone: "UTC" });
  const hh = String(Math.floor(slot.minute / 60)).padStart(2, "0");
  const mm = String(slot.minute % 60).padStart(2, "0");
  return `${day}, ${hh}:${mm}`;
}

/** Unclean reasons that are the user's corrections (Teach has something to learn). */
const CORRECTED: Unclean[] = ["sent_back", "typed", "interrupted", "declined", "redirect"];

/** A loosening, as "it would …" goes on. */
function loosening(l: Loosening): string {
  switch (l.kind) {
    case "never_command_removed":
    case "never_path_removed":
      return `drop the never rule ${l.pattern}`;
    case "checkpoint_weakened":
      return `weaken the check before ${l.before.join(", ")}`;
    case "tool_allowed":
      return `pre-approve ${l.rule}`;
    case "browser_site_added":
      return `use your browser on ${l.site}`;
    case "connector_added":
      return `read from your connectors with ${connectorsText([l.tool])}`;
    case "browser_actions_allowed":
      return "click, type and run scripts in your browser without asking";
    case "publish_changed":
      return "change where work is published";
    case "engine_changed":
      return "change the agent";
    case "trigger_changed":
      return "change how it starts";
  }
}

/** How the daemon names a folder run's own folder from its start time: 2026-12-16-1400. */
function stamp(d: Date): string {
  const two = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}-${two(d.getHours())}${two(d.getMinutes())}`;
}

/** What a run does about an input nobody filled in. */
export function inputHint(input: { default: string; from?: string }): string {
  if (input.default) return `default: ${input.default}`;
  return input.from ? `leave empty: the run uses ${input.from}` : "none: give one each time";
}

/** A part of a recipe as lines, to show what a change does to it. */
export function field(t: Taskling, section: Section): string[] {
  switch (section) {
    case "description":
      return [t.description];
    case "done_when":
      return [t.done_when];
    case "steps":
      return t.steps;
    case "rules":
      return (t.rules ?? []).map((r) => r.text);
    case "inputs":
      return (t.inputs ?? []).map((i) => `{${i.name}} default ${i.default}${i.from ? `, from ${i.from}` : ""}`);
    case "checkpoints":
      return (t.checkpoints ?? []).map((c) => `before ${c.before.join(", ")} (shows the ${c.show})`);
    case "never":
      return [...t.never.commands.map((c) => `command: ${c}`), ...t.never.paths.map((p) => `path: ${p}`)];
    case "publish":
      return [PUBLISH[t.publish ?? "pr"]];
    case "tools":
      return [
        ...t.tools.allow,
        ...(t.tools.browser?.sites ?? []).map((site) => `your browser on ${site}`),
        ...(t.tools.browser?.actions === "allow" ? ["clicks, typing and scripts in your browser without asking"] : []),
        ...(t.tools.connectors ?? []).map((tool) => `reads from ${connectorsText([tool])}`),
      ];
    case "assumed":
      return t.assumed ?? [];
    case "trigger":
      return [t.trigger.kind];
    case "engine":
      return [t.engine];
    case "model":
      return [modelName(t.model)];
  }
}

/** Before and after, in order: the lines both keep (dimmed), and what goes
 * and comes where it does, so a reorder or a duplicate shows. */
export function diffBlock(before: string[], after: string[]): HTMLElement {
  // Longest common subsequence: the lines kept in place.
  const n = before.length;
  const m = after.length;
  // keep[i * (m + 1) + j]: how many lines from i and j on stay in place.
  const keep = new Array<number>((n + 1) * (m + 1)).fill(0);
  const at = (i: number, j: number) => keep[i * (m + 1) + j] ?? 0;
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--) keep[i * (m + 1) + j] = before[i] === after[j] ? at(i + 1, j + 1) + 1 : Math.max(at(i + 1, j), at(i, j + 1));
  const lines: HTMLElement[] = [];
  let i = 0;
  let j = 0;
  while (i < n || j < m) {
    if (i < n && j < m && before[i] === after[j]) {
      lines.push(h("span", { class: "k" }, `  ${before[i]}\n`));
      i++;
      j++;
    } else if (j < m && (i === n || at(i, j + 1) >= at(i + 1, j))) {
      lines.push(h("span", { class: "a" }, `+ ${after[j]}\n`));
      j++;
    } else {
      lines.push(h("span", { class: "d" }, `- ${before[i]}\n`));
      i++;
    }
  }
  return h("pre", { class: "diff" }, ...lines);
}

/** Where each export goes, as its tab says it. */
const ROOTS: Record<ExportFile["root"], string> = { claude: "Claude Code skill", agents: "Codex skill" };
const ON_DISK: Record<ExportFile["on_disk"], string> = {
  same: "Up to date",
  differs: "Changed on disk: the next save overwrites it",
  missing: "Not written yet",
  unreadable: "Can't be read",
};
type Mode = "view" | "share" | "run" | "compare" | "edit" | "look" | "remove" | "automate";

const MAC = /Mac|iPhone|iPad/.test(navigator.platform);

export interface PageActions {
  /** It was removed, here or elsewhere. */
  removed(): void;
  /** A run started: show its terminal. */
  ran(session: string, folder: boolean): void;
  /** The breadcrumb: back to the library. */
  home(): void;
  /** The folder a session ran in, to suggest as the repository. */
  folderOf(session: string): string | null;
  /** The sessions there are, newest first (to teach from one). */
  sessions(): SessionEntry[];
}

export class TasklingPage {
  private got: Got | null = null;
  private mode: Mode = "view";
  /** A recipe that doesn't load: removing it is being confirmed. */
  private confirmBroken = false;
  private draft: { steps: string[]; rules: string[]; done_when: string; publish: Publish; model: string; sites: string[]; actions: Browser["actions"]; connectors: string[] } = { connectors: [], model: "", steps: [], rules: [], done_when: "", publish: "pr", sites: [], actions: "ask" };
  private look: Look | null = null;
  private error: string | null = null;
  /** The Share form: where, what would be written there, and what was. */
  private share: { repo: string; preview: Methods["share.preview"]["result"] | null } = { repo: "", preview: null };
  private wrote: string | null = null;
  /** Saved, but something after the save went wrong (e.g. the export). */
  private warning: string | null = null;
  private dead = false;
  /** The Run form, kept across renders so typing isn't lost. */
  private runForm = { repo: "", base: "", inputs: {} as Record<string, string>, note: "", test: false, replay: false };
  /** What a replay would start from, asked for when it's picked; or why there can't be one. */
  private origin: Methods["taskling.origin"]["result"] | { problem: string } | null = null;
  /** The replay being compared with its session, and the answer. */
  private compared: { id: string; got: Methods["run.compare"]["result"] | null } | null = null;
  private starting = false;
  /** Run was asked for before the spec had loaded. */
  private runWhenLoaded = false;
  /** The Roll back being confirmed: to which version, from the one on
   * screen when it opened (if that changes, the confirm is dropped). */
  private rollbackTo: { to: number; seen: number } | null = null;
  private exportsOpen = false;
  private allRuns = false;
  private exportTab: ExportFile["root"] = "claude";
  /** The schedule form, kept across renders. */
  private plan = { on: "schedule" as PlanOn, date: "", at: "09:00", days: ["mon", "tue", "wed", "thu", "fri"] as Weekday[], repo: "", base: "", inputs: {} as Record<string, string>, note: "" };

  constructor(
    private root: HTMLElement,
    private daemon: Daemon,
    readonly name: string,
    private actions: PageActions,
  ) {
    document.addEventListener("keydown", this.keys);
    void this.reload();
  }

  dispose(): void {
    this.dead = true;
    document.removeEventListener("keydown", this.keys);
  }

  /** ⌘↵ runs it, as the Run button does. */
  private keys = (e: KeyboardEvent): void => {
    if (e.key === "Enter" && (MAC ? e.metaKey : e.ctrlKey) && this.mode === "view" && this.got && !this.got.paused && this.got.taskling.engine !== "codex") {
      e.preventDefault();
      this.startRun();
    }
  };

  /** The library changed: show the current spec, unless mid-edit. */
  async reload(): Promise<void> {
    if (this.mode !== "view" || this.dead) return;
    try {
      this.got = await this.daemon.call("taskling.get", { name: this.name });
      this.error = null;
      if (this.runWhenLoaded && !this.dead) {
        this.runWhenLoaded = false;
        this.startRun(this.runForm.test);
        return;
      }
    } catch (error) {
      this.got = null;
      this.error = (error as Error).message;
      // Removed elsewhere: this page has nothing left to show.
      if (this.error.startsWith("no taskling called")) {
        this.dispose();
        this.actions.removed();
        return;
      }
    }
    this.render();
  }

  private lookOf(t: Taskling): Look {
    const fallback = defaultLook(t.name);
    return t.look ? safeLook(t.look, fallback) : fallback;
  }

  private async act(work: () => Promise<void>): Promise<void> {
    this.error = null;
    this.warning = null;
    try {
      await work();
      this.mode = "view";
      await this.reload();
    } catch (error) {
      this.error = (error as Error).message;
      this.render();
    }
  }

  private render(): void {
    if (this.dead) return;
    const t = this.got?.taskling;
    if (!t) {
      // A spec that doesn't load: say why; try again first (a hand edit may
      // be half-saved), and removing it, which deletes its history too, is
      // confirmed.
      const actions = !this.error
        ? null
        : this.confirmBroken
          ? h(
              "div",
              { class: "fld confirm", role: "alertdialog", "aria-label": `Remove ${this.name}` },
              h("h2", {}, `Remove ${this.name}?`),
              h("p", {}, "Deletes its spec, versions, run history and the skill files Tasklings made. Your own skills are untouched."),
              h(
                "div",
                { class: "range" },
                h("button", { class: "btn", type: "button", onclick: () => ((this.confirmBroken = false), this.render()) }, "Keep it"),
                h("button", { class: "btn danger", type: "button", id: "confirm-remove-broken", onclick: () => void this.removeBroken() }, "Remove"),
              ),
            )
          : h(
              "div",
              { class: "range" },
              h("button", { class: "btn", type: "button", id: "retry-load", onclick: () => void this.reload() }, "Try again"),
              h("button", { class: "btn danger", type: "button", id: "remove-broken", onclick: () => ((this.confirmBroken = true), this.render()) }, `Remove ${this.name}…`),
            );
      this.root.replaceChildren(h("div", { class: "page" }, h("div", { class: "detail" }, h("p", { id: "notice", role: this.error ? "alert" : false }, this.error ?? "Loading…"), actions)));
      return;
    }
    const look = this.mode === "look" && this.look ? this.look : this.lookOf(t);
    const viewing = this.mode === "view";
    const paused = this.got?.paused ?? false;
    const run = h(
      "button",
      {
        class: "btn primary",
        type: "button",
        id: "run",
        disabled: !viewing || paused || t.engine === "codex",
        title: paused ? "Paused: resume it to run it" : t.engine === "codex" ? "Runs use Claude Code; this taskling is for Codex" : false,
        onclick: () => this.startRun(),
      },
      "Run",
      h("kbd", {}, "⌘↵"),
    );
    const button = (label: string, onclick: () => void, id?: string) => h("button", { class: "btn", type: "button", id: id ?? false, disabled: !viewing, onclick }, label);
    const header = h(
      "div",
      { class: "dhead" },
      mascot(look, "big"),
      h(
        "div",
        {},
        h("h1", {}, t.name, paused ? h("span", { class: "c3 tag" }, "Paused") : null),
        h("p", {}, t.description),
        h(
          "div",
          { class: "acts" },
          run,
          button("Edit", () => this.startEdit(t)),
          button("Change look", () => ((this.mode = "look"), (this.look = this.lookOf(t)), this.render())),
          button("Teach from a session…", () => ((this.picking = true), this.render()), "teach-from"),
          button("Share…", () => this.startShare(t), "share"),
          button(paused ? "Resume" : "Pause", () => void this.act(async () => void (await this.daemon.call("taskling.pause", { name: t.name, paused: !paused }))), "pause"),
          button("Remove", () => ((this.mode = "remove"), this.render())),
        ),
        paused ? h("p", { class: "note" }, `Paused: Tasklings won't start new runs. Running ones carry on, and /${t.name} still works in Claude Code.`) : null,
      ),
    );
    const body =
      this.mode === "run"
        ? this.runView(t)
        : this.mode === "edit"
          ? this.editView(t)
          : this.mode === "look"
            ? this.lookView(t)
            : this.mode === "remove"
              ? this.removeView(t)
              : this.mode === "share"
                ? this.shareView(t)
              : this.mode === "automate"
                ? this.automateView(t)
                : this.mode === "compare"
                ? this.compareView()
                : this.recipeView(t);
        // A live update rebuilds the page: keep where the user was reading and
    // what they were on.
    const scrolled = this.root.querySelector(".page")?.scrollTop ?? 0;
    const focused = document.activeElement instanceof HTMLElement && this.root.contains(document.activeElement) ? document.activeElement.id : "";
    this.root.replaceChildren(
      h(
        "div",
        { class: "bar" },
        h("button", { class: "link", type: "button", id: "crumb-home", onclick: () => this.actions.home() }, "Tasklings"),
        h("span", { class: "c3" }, "/"),
        h("h1", {}, t.name),
        h("span", { class: "grow" }),
      ),
      h(
        "div",
        { class: "page" },
        h(
          "div",
          { class: "detail" },
          header,
          this.error ? h("p", { class: "note bad", role: "alert" }, this.error) : null,
          this.warning ? h("p", { class: "note bad", role: "status" }, this.warning) : null,
          this.wrote && viewing ? h("p", { class: "note", role: "status", id: "wrote" }, "Wrote ", h("span", { class: "mono" }, this.wrote), ". Commit and push it: anyone who pulls and works there in Tasklings can add it from Home.") : null,
          ...body,
        ),
      ),
    );
    const page = this.root.querySelector(".page");
    if (page) page.scrollTop = scrolled;
    if (focused) (this.root.querySelector(`#${CSS.escape(focused)}`) as HTMLElement | null)?.focus({ preventScroll: true });
  }

  private async removeBroken(): Promise<void> {
    try {
      await this.daemon.call("taskling.remove", { name: this.name });
      this.dispose();
      this.actions.removed();
    } catch (error) {
      this.error = (error as Error).message;
      this.render();
    }
  }

  private recipeView(t: Taskling): Child[] {
    const source = this.got?.source;
    const history = this.got?.history ?? [];
    const fact = (label: string, value: Child, note?: string) => h("div", {}, h("span", {}, label), value, note ? h("span", {}, note) : null);
    const section = (title: string, note: string | null, ...children: Child[]) =>
      h("section", {}, h("h2", {}, title, note ? h("span", { class: "c3" }, note) : null), ...children);
    const list = (items: Child[]) => h("ul", { class: "plain" }, ...items.map((item) => h("li", {}, item)));
    return [
      h(
        "div",
        { class: "facts" },
        fact("Starts", ...this.startsFact(t)),
        fact("Runs on", ENGINE[t.engine], t.model ? modelName(t.model) : ""),
        fact(
          `Last ${this.got!.stats.days} days`,
          recentRuns(this.got!.stats, t.place),
          [this.got!.stats.last ? lastRun(this.got!.stats.last, t.place) : "", `${this.got!.stats.clean} clean in all`].filter(Boolean).join(" · "),
        ),
        t.place === "folder" ? fact("Writes", "A new folder each run") : fact("Publishes", PUBLISH_SHORT[t.publish ?? "pr"]),
      ),
      // A step a run can't do: it would stop there.
      this.got!.gh_writes.length
        ? h(
            "p",
            { class: "flat warn", id: "gh-writes" },
            ...inline(`A run can only read with gh, so it would stop at ${this.got!.gh_writes.map((c) => `\`${c}\``).join(", ")}. Do that step yourself, or edit the recipe.`),
          )
        : null,
      ...(this.picking ? [this.pickerView(t)] : []),
      ...this.suggestionsView(t),
      // How it has been going, then what it does.
      this.runsSection(),
      this.automationSection(t),
      section(
        "Recipe",
        `Version ${t.version}${history.length > 1 ? ` · ${history.length - 1} earlier` : ""}`,
        h("ol", { class: "steps" }, ...t.steps.map((step) => h("li", {}, h("span", {}, ...inline(step))))),
      ),
      section("Done when", null, h("p", { class: "flat" }, ...inline(t.done_when))),
      t.rules?.length
        ? section(
            "Rules",
            null,
            list(t.rules.map((r) => h("span", {}, ...inline(r.text), r.learned_from ? h("span", { class: "mark" }, `turn ${r.learned_from.turn}`) : null))),
          )
        : null,
      t.inputs?.length
        ? section("Inputs", "asked for when it runs", list(t.inputs.map((i) => h("span", {}, h("span", { class: "mono" }, `{${i.name}}`), h("span", { class: "c3" }, ` ${inputHint(i)}`)))))
        : null,
      section("Permissions", "what its runs may do", permissionsTable(t, this.got!.allowed, this.got!.mode)),
      section(
        "Assumed, not asked",
        null,
        t.assumed?.length ? h("ul", { class: "assume" }, ...t.assumed.map((a) => h("li", {}, ...inline(a)))) : h("p", { class: "flat c2" }, "Nothing assumed."),
      ),
      this.historySection(t, source ?? null),
      this.exportsSection(),
    ].filter((e): e is HTMLElement => e !== null);
  }

  /** The skill files made from the recipe: folded, since the recipe above
   * says what they do, with whether the copies in place match. */
  private exportsSection(): HTMLElement {
    const { files, dropped_tools } = this.got!.exports;
    const roots = [...new Set(files.map((f) => f.root))];
    const tab = roots.includes(this.exportTab) ? this.exportTab : (roots[0] ?? "claude");
    const off = files.find((f) => f.on_disk !== "same");
    return h(
      "section",
      { id: "exports" },
      h(
        "details",
        // Kept across the rebuild a live update makes.
        { open: this.exportsOpen, ontoggle: (e) => (this.exportsOpen = (e.target as HTMLDetailsElement).open) },
        h("summary", {}, h("h2", {}, "Exported files", h("span", { class: off ? "warn" : "c3" }, ON_DISK[off?.on_disk ?? "same"]))),
        roots.length < 2
          ? null
          : h(
              "span",
              { class: "seg", role: "group", "aria-label": "Export" },
              ...roots.map((root) =>
                h("button", { type: "button", "aria-pressed": String(root === tab), onclick: () => ((this.exportTab = root), this.render()) }, ROOTS[root]),
              ),
            ),
        ...files
          .filter((f) => f.root === tab)
          .flatMap((f) => [
            h("p", { class: "mono c3 fpath" }, f.path, " ", h("span", { class: f.on_disk === "same" ? "ok" : "warn" }, ON_DISK[f.on_disk], f.problem ? ` (${f.problem})` : "")),
            h("pre", { class: "code" }, f.text),
          ]),
        dropped_tools.length
          ? h("p", { class: "flat c3" }, `Claude Code asks first for ${dropped_tools.join(", ")}, because a check or a never rule covers them.`)
          : null,
      ),
    );
  }

  /** The facts strip's "Starts": what will actually happen. On its own
   * only while nothing holds it (paused, waiting for a confirmation, or
   * stopped by an error say so instead). */
  private startsFact(t: Taskling): [string, string] {
    const a = this.got!.automation;
    // "Runs on" beside it names the agent.
    const by = `/${t.name}`;
    if (!a.automation || a.error) return [STARTS[t.trigger.kind], a.error ? "Not on its own: see below" : by];
    if (this.got!.paused) return ["Paused", `${whenText(a.automation.when)} once resumed`];
    if (a.stale) return ["Waiting for you", `Confirm version ${t.version} to run it on its own`];
    return [whenText(a.automation.when), by];
  }

  private automationSection(t: Taskling): HTMLElement {
    const a = this.got!.automation;
    const clean = this.got!.stats.clean;
    const head = h("h2", {}, "Automation");
    const folder = t.place === "folder";
    const stop = h("button", { class: "btn", type: "button", id: "unautomate", disabled: this.mode !== "view", onclick: () => void this.act(async () => void (await this.daemon.call("automation.clear", { name: t.name }))) }, "Stop running on its own");
    if (a.error) {
      return h("section", { id: "automation" }, head, h("p", { class: "flat bad" }, `Nothing starts on its own: ${a.error}`), h("div", { class: "range" }, stop));
    }
    if (!a.automation && t.tools.connectors?.length) {
      return h("section", { id: "automation" }, head, h("p", { class: "flat c2", id: "connectors-attended" }, "It reads from your connectors, so it can't run on its own yet."));
    }
    if (!a.automation && t.tools.browser?.sites.length) {
      return h(
        "section",
        { id: "automation" },
        head,
        h("p", { class: "flat c2", id: "browser-attended" }, "It uses your browser, so it can't run on its own yet."),
      );
    }
    if (!a.automation) {
      const status =
        clean < a.clean_needed
          ? h("p", { class: "flat c2", title: "Clean: published or marked done, with nothing sent back or corrected" }, `${clean} of ${a.clean_needed} recommended clean runs so far.`)
          : h("p", { class: "flat c2" }, `${clean} clean runs.`);
      return h(
        "section",
        { id: "automation" },
        head,
        h("div", { class: "status-row" }, status, h("button", { class: "btn", type: "button", id: "automate", disabled: this.mode !== "view", onclick: () => this.startAutomate(t) }, "Automate…")),
      );
    }
    const auto = a.automation;
    const at = "once" in auto.when ? `once, ${onceText(auto.when.once)}` : "schedule" in auto.when ? when(auto.when.schedule) : null;
    const where =
      at && auto.folder
        ? [`Runs ${at}, in `, h("span", { class: "mono" }, auto.folder), "."]
        : at
          ? [`Runs ${at}, in `, h("span", { class: "mono" }, auto.repo ?? ""), " from ", h("span", { class: "mono" }, auto.base), "."]
          : ["Runs when a required check fails on one of your pull requests in ", h("span", { class: "mono" }, auto.repo ?? ""), ", on that pull request's branch."];
    // What happens with nobody there, after "Next: …".
    const waits = folder
      ? "Each run ends when it finishes, and what it would check with you is refused."
      : "It waits for you only to publish.";
    return h(
      "section",
      { id: "automation" },
      head,
      h("p", { class: "flat" }, ...where),
      auto.note ? h("p", { class: "flat c2", id: "automation-note" }, "Its note: ", h("q", {}, auto.note)) : null,
      auto.forced && clean < a.clean_needed ? h("p", { class: "flat warn", id: "armed-anyway" }, `Armed anyway, with ${clean} of ${a.clean_needed} clean runs.`) : null,
      this.got!.paused
        ? h("p", { class: "flat warn", id: "automation-paused" }, "Paused: nothing starts on its own until you resume. Missed times are skipped.")
        : a.stale
        ? h(
            "p",
            { class: "flat warn" },
            `The recipe changed since you agreed to version ${auto.version}. It won't run on its own until you confirm version ${t.version}. `,
            // Through the form, with its permissions, whatever the clean runs.
            h("button", { class: "link", type: "button", id: "confirm-version", onclick: () => this.startAutomate(t, auto) }, `Look at version ${t.version}…`),
          )
        : a.due_next
          ? h("p", { class: "flat c3" }, `Next: ${slotText(a.due_next)}. ${waits}`)
          : h("p", { class: "flat c3" }, waits),
      a.poll_error ? h("p", { class: "flat warn" }, `Couldn't look at your pull requests: ${a.poll_error}`) : null,
      a.fires.length
        ? h(
            "ul",
            { class: "plain fires" },
            ...a.fires.map((f) => h("li", { class: f.outcome === "started" ? "" : "c3" }, `${fireWhere(f)} · ${FIRED[f.outcome]}${f.why ? `: ${f.why}` : ""}`)),
          )
        : null,
      h("div", { class: "range" }, h("button", { class: "btn", type: "button", disabled: this.mode !== "view", onclick: () => this.startAutomate(t, auto) }, "Change…"), stop),
    );
  }

  private startAutomate(t: Taskling, from?: Automation): void {
    // Once defaults to tomorrow, at the time on screen.
    const tomorrow = isoDate(new Date(Date.now() + 86_400_000));
    this.plan = from
      ? {
          on: "once" in from.when ? "once" : "schedule" in from.when ? "schedule" : "ci",
          date: "once" in from.when ? from.when.once.date : tomorrow,
          at: "once" in from.when ? from.when.once.at : "schedule" in from.when ? from.when.schedule.at : "09:00",
          days: "schedule" in from.when ? [...from.when.schedule.days] : ["mon", "tue", "wed", "thu", "fri"],
          repo: from.repo ?? from.folder ?? "",
          base: from.base,
          inputs: { ...(from.inputs ?? {}) },
          note: from.note ?? "",
        }
      : { ...this.plan, date: this.plan.date || tomorrow, repo: this.plan.repo || this.runForm.repo || (this.got!.source && this.actions.folderOf(this.got!.source.session)) || "" };
    this.mode = "automate";
    this.error = null;
    this.render();
  }

  /** Arms the recipe on screen: the daemon refuses if it changed since. */
  /** `force` is the user's choice on this screen (the form warned beside its button), never carried over from an earlier arming. */
  private arm(t: Taskling, automation: Omit<Methods["automation.set"]["params"]["automation"], "digest" | "force">, force: boolean): void {
    const digest = this.got?.digest;
    if (!digest) return;
    void this.act(async () => void (await this.daemon.call("automation.set", { name: t.name, automation: { ...automation, digest, ...(force ? { force } : {}) } })));
  }

  private automateView(t: Taskling): Child[] {
    const plan = this.plan;
    // Below the gate when this form is drawn: the warning beside the button
    // and the flag sent both come from this one value.
    const clean = this.got!.stats.clean;
    const needed = this.got!.automation.clean_needed;
    const anyway = clean < needed;
    const folder = t.place === "folder";
    // Nothing in a folder fails CI.
    if (folder && plan.on === "ci") plan.on = "schedule";
    const choices = PLAN_ON.filter(([on]) => !(folder && on === "ci"));
    const field = (label: string, id: string, value: string, placeholder: string, set: (v: string) => void, type = "text", wide = false) =>
      h(
        "label",
        { class: `fld${wide ? " wide" : ""}` },
        h("span", { class: "c3" }, label),
        Object.assign(h("input", { type, id, placeholder, spellcheck: "false", oninput: (e) => set((e.target as HTMLInputElement).value) }), { value }),
      );
    const days = h(
      "div",
      { class: "fld fit" },
      h("span", { class: "c3" }, "On"),
      h(
        "div",
        { class: "days", role: "group", "aria-label": "Days" },
        ...WEEK.map(([day, label]) =>
          h(
            "label",
            { class: "check" },
            Object.assign(
              h("input", {
                type: "checkbox",
                "data-day": day,
                onchange: (e) => {
                  const on = (e.target as HTMLInputElement).checked;
                  plan.days = on ? [...plan.days, day] : plan.days.filter((d) => d !== day);
                },
              }),
              { checked: plan.days.includes(day) },
            ),
            h("span", {}, label),
          ),
        ),
      ),
    );
    const note = h("textarea", { id: "plan-message", rows: "3", "aria-label": "Note",  maxlength: String(NOTE_MAX), placeholder: "Optional. Why it runs, or anything to do differently.", oninput: (e) => (plan.note = (e.target as HTMLTextAreaElement).value) }) as HTMLTextAreaElement;
    note.value = plan.note;
    const save = () => {
      const inputs = Object.fromEntries(Object.entries(plan.inputs).filter(([, v]) => v.trim() !== ""));
      const when = plan.on === "once" ? { once: { date: plan.date, at: plan.at } } : plan.on === "schedule" ? { schedule: { at: plan.at, days: plan.days } } : { ci_failed: {} };
      const extra = { inputs, when, ...(plan.note.trim() ? { note: plan.note.trim() } : {}) };
      this.arm(t, folder ? { version: t.version, folder: plan.repo.trim(), ...extra } : { version: t.version, repo: plan.repo.trim(), base: plan.base.trim(), ...extra }, anyway);
    };
    return [
      h(
        "div",
        { class: "fld" },
        h("h2", {}, `Automate ${t.name}`),
        h(
          "p",
          {},
          folder
            ? `Version ${t.version} runs with nobody watching, in a new folder of its own each time, and the run ends when it finishes.`
            : `Version ${t.version} runs with nobody watching, and publishes only after you approve.`,
        ),
      ),
      h(
        "div",
        { class: "fld" },
        h("h3", {}, "When"),
        h(
          "div",
          { class: "opts inline", role: "radiogroup", "aria-label": "When" },
          ...choices.map(([on, label]) =>
            h(
              "label",
              {},
              Object.assign(h("input", { type: "radio", name: "plan-on", value: on, "data-on": on, onchange: () => ((plan.on = on), this.render()) }), { checked: plan.on === on }),
              h("span", {}, label),
            ),
          ),
        ),
        plan.on === "ci"
          ? null
          : h(
              "div",
              { class: "row" },
              plan.on === "once" ? field("Date", "plan-date", plan.date, "", (v) => (plan.date = v), "date") : null,
              field("At", "plan-at", plan.at, "09:00", (v) => (plan.at = v), "time"),
              plan.on === "schedule" ? days : null,
            ),
        // Only the chosen option's fine print.
        h("p", { class: "flat c3", id: "plan-note" }, PLAN_ON.find(([on]) => on === plan.on)![2]),
      ),
      h(
        "div",
        { class: "fld" },
        h("h3", {}, "Where"),
        folder
          ? h(
              "div",
              { class: "row" },
              field("Folder", "plan-folder", plan.repo, "/path/to/a/folder", (v) => (plan.repo = v), "text", true),
            )
          : h(
              "div",
              { class: "row" },
              field("Repository folder", "plan-repo", plan.repo, "/path/to/your/repo", (v) => (plan.repo = v), "text", true),
              plan.on === "ci" ? null : field("Start from branch", "plan-base", plan.base, "main", (v) => (plan.base = v)),
            ),
        folder ? h("p", { class: "flat c3" }, "Claude Code must already trust it: the folder you recorded in is. Nobody is there to answer its question.") : null,
      ),
      t.inputs?.length
        ? h(
            "div",
            { class: "fld" },
            h("h3", {}, "Inputs"),
            h("div", { class: "row" }, ...t.inputs.map((input) => field(input.name, `plan-input-${input.name}`, plan.inputs[input.name] ?? "", inputHint(input), (v) => (plan.inputs[input.name] = v)))),
          )
        : null,
      h("div", { class: "fld" }, h("h3", {}, plan.on === "once" ? "Note for the run" : "Note for each run"), h("p", {}, "Added to what Claude reads after the recipe."), note),
      h(
        "div",
        { class: "fld" },
        h("h3", {}, "With nobody watching"),
        h("p", {}, folder ? "What it would check with you is refused." : "What it would check with you is refused. Publishing still waits for your approval."),
        permissionsTable(t, this.got!.allowed, this.got!.mode),
      ),
      h(
        "div",
        { class: "pfoot" },
        anyway
          ? h(
              "span",
              { class: "note warn", id: "anyway-warning" },
              folder
                ? `${clean} of ${needed} recommended clean runs. Everything it does happens unattended.`
                : `${clean} of ${needed} recommended clean runs. Nothing is published until you approve, but everything else happens unattended.`,
            )
          : h("span", { class: "grow" }),
        h("button", { class: "btn", type: "button", onclick: () => ((this.mode = "view"), (this.error = null), this.render()) }, "Cancel"),
        h("button", { class: "btn primary", type: "button", id: "save-automation", onclick: save }, plan.on === "once" ? "Schedule run" : plan.on === "schedule" ? "Save schedule" : "Turn on"),
      ),
    ];
  }

  /** Starts a suggested change from the corrections in `session`. */
  private teach(session: string): void {
    void this.act(async () => void (await this.daemon.call("teach.start", { name: this.name, session })));
  }

  /** "Teach from a session…": the sessions with turns, to pick one. */
  private picking = false;
  /** The picker shows every session, not just the newest few. */
  private pickAll = false;
  private pickerView(t: Taskling): HTMLElement {
    const all = this.actions.sessions().filter((s) => s.turns > 0);
    const sessions = this.pickAll ? all : all.slice(0, PICKER_SHOWN);
    return h(
      "section",
      { id: "teach-picker" },
      h("h2", {}, "Teach from a session", h("span", { class: "c3" }, "where you did this job and corrected how")),
      sessions.length
        ? h(
            "ul",
            { class: "plain" },
            ...sessions.map((s) =>
              h(
                "li",
                {},
                h("button", { class: "link", type: "button", "data-teach-session": s.id, onclick: () => ((this.picking = false), this.teach(s.id)) }, s.title ?? "Untitled session"),
                h("span", { class: "c3" }, ` · ${s.cwd?.split("/").filter(Boolean).pop() ?? ""} · ${s.turns === 1 ? "1 turn" : `${s.turns} turns`}`),
              ),
            ),
          )
        : h("p", { class: "flat c2" }, "No sessions with turns yet."),
      all.length > sessions.length
        ? h(
            "p",
            { class: "flat c3" },
            `The newest ${sessions.length} of ${all.length}. `,
            h("button", { class: "link", type: "button", id: "teach-show-all", onclick: () => ((this.pickAll = true), this.render()) }, "Show all"),
          )
        : null,
      h("div", { class: "range" }, h("button", { class: "btn", type: "button", onclick: () => ((this.picking = false), this.render()) }, "Cancel")),
    );
  }

  private suggestionsView(t: Taskling): HTMLElement[] {
    const runs = this.got!.runs;
    return this.got!.suggestions.map((g) => {
      const fromRun = runs.find((r) => r.session === g.session);
      // Where it came from, so a diff can be judged against what happened.
      const source = this.actions.sessions().find((s) => s.id === g.session);
      const folder = source?.cwd?.split("/").filter(Boolean).pop();
      const where = fromRun
        ? `From your corrections in a run ${ago(fromRun.started_ms)}`
        : source
          ? `From your corrections in “${source.title ?? "an untitled session"}”${folder ? ` in ${folder}` : ""}${source.started_ms ? `, ${ago(source.started_ms)}` : ""}`
          : "From your corrections in a session that's no longer here";
      const dismiss = h("button", { class: "btn", type: "button", "data-dismiss": g.id, onclick: () => void this.act(async () => void (await this.daemon.call("teach.dismiss", { name: t.name, id: g.id }))) }, "Dismiss");
      const body: (HTMLElement | null)[] =
        g.stage === "running"
          ? [h("p", { class: "flat c2" }, "Working out a change from your corrections…")]
          : g.stage === "failed"
            ? [h("p", { class: "flat bad" }, g.error), h("div", { class: "range" }, dismiss)]
            : g.stage === "refused"
              ? [
                  h(
                    "p",
                    { class: "flat" },
                    `Refused: it would ${g.loosens.map(loosening).join(", ")}. Teach only tightens a recipe. Use Edit if you mean it.`,
                  ),
                  h("div", { class: "range" }, dismiss),
                ]
              : g.stage === "unchanged"
                ? [h("p", { class: "flat c2" }, "Your corrections don't change the recipe."), h("div", { class: "range" }, dismiss)]
                : [
                  g.stale
                    ? h(
                        "p",
                        { class: "flat warn" },
                        `Made from version ${g.from_version}. The recipe has changed since, so it can't be applied. `,
                        h("button", { class: "link", type: "button", "data-teach-again": g.id, onclick: () => void this.teach(g.session) }, "Teach again from the same session"),
                      )
                    : null,
                  ...g.changes.map((section) => h("div", {}, h("p", { class: "flat c3" }, SECTION[section]), diffBlock(field(t, section), field(g.proposed, section)))),
                  h(
                    "div",
                    { class: "range" },
                    h(
                      "button",
                      {
                        class: "btn primary",
                        type: "button",
                        "data-apply": g.id,
                        disabled: g.stale || this.mode !== "view",
                        onclick: () =>
                          void this.act(async () => {
                            const done = await this.daemon.call("teach.apply", { name: t.name, id: g.id });
                            if (done.export_error) this.warning = done.export_error;
                          }),
                      },
                      "Apply to recipe",
                    ),
                    dismiss,
                  ),
                ];
      return h(
        "section",
        { class: "suggestion", "data-suggestion": g.id },
        h("h2", {}, "Suggested change", h("span", { class: "c3" }, where)),
        h("div", { class: "suggest" }, ...body),
      );
    });
  }

  private historySection(t: Taskling, source: Got["source"]): HTMLElement {
    const rows = this.got!.history.map((v) => {
      const current = v.version === t.version;
      const what =
        v.changes !== null
          ? sections(v.changes)
          : v.version === 1
            ? source
              ? `Hatched from turns ${source.from}–${source.to} of session ${source.session.slice(0, 8)}`
              : this.got!.added_from
                ? `Added from ${this.got!.added_from}`
                : "First version"
            : "—";
      const action = current
        ? h("span", { class: "c3" }, "Current")
        : !v.loads
          ? h("span", { class: "bad" }, "Doesn't load")
          : !v.restores?.length
            ? h("span", { class: "c3" }, "Same as current")
            : h("button", { class: "btn", type: "button", "data-rollback": String(v.version), disabled: this.mode !== "view", onclick: () => ((this.rollbackTo = { to: v.version, seen: t.version }), this.render()) }, "Roll back");
      return h(
        "tr",
        {},
        h("td", { class: "mono" }, `v${v.version}`),
        h("td", { class: "c2" }, v.saved_ms ? ago(v.saved_ms) : "—"),
        h("td", {}, what),
        h("td", { class: "act" }, action),
      );
    });
    // Changed meanwhile (an edit in another window): look again first.
    if (this.rollbackTo && this.rollbackTo.seen !== t.version) this.rollbackTo = null;
    const seen = this.rollbackTo?.seen ?? t.version;
    const target = this.rollbackTo === null ? null : this.got!.history.find((v) => v.version === this.rollbackTo!.to);
    const confirm = target
      ? h(
          "div",
          { class: "suggest", role: "alertdialog", "aria-label": `Roll back to version ${target.version}` },
          h(
            "span",
            {},
            `Roll back to version ${target.version}? It changes ${sectionsInProse(target.restores ?? [])}, and is saved as version ${t.version + 1}. Nothing is lost.`,
          ),
          h(
            "div",
            { class: "range" },
            h(
              "button",
              {
                class: "btn primary",
                type: "button",
                id: "confirm-rollback",
                onclick: () =>
                  void this.act(async () => {
                    const done = await this.daemon.call("taskling.rollback", { name: t.name, to: target.version, version: seen });
                    this.rollbackTo = null;
                    if (done.export_error) this.warning = done.export_error;
                  }),
              },
              `Roll back to v${target.version}`,
            ),
            h("button", { class: "btn", type: "button", onclick: () => ((this.rollbackTo = null), this.render()) }, "Cancel"),
          ),
        )
      : null;
    return h(
      "section",
      { id: "history" },
      h("h2", {}, "History"),
      confirm,
      h(
        "div",
        { class: "tbl" },
        h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "Version"), h("th", {}, "Saved"), h("th", {}, "Change"), h("th", {}))), h("tbody", {}, ...rows)),
      ),
    );
  }

  /** Its latest runs, the rest one click away. Nothing before the first:
   * the facts above already say so. */
  private runsSection(): HTMLElement | null {
    const all = this.got!.runs;
    if (!all.length) return null;
    const runs = this.allRuns ? all : all.slice(0, RUNS_FIRST);
    const duration = (from: number, to: number | null) => {
      if (to === null) return "—";
      const minutes = Math.round((to - from) / 60000);
      return minutes < 60 ? `${minutes}m` : `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
    };
    return h(
      "section",
      { id: "runs" },
      h(
        "h2",
        {},
        "Runs",
        this.got!.stats.total > runs.length ? h("span", { class: "c3" }, `latest ${runs.length}`) : null,
        all.length > runs.length ? h("button", { class: "link", type: "button", id: "runs-all", onclick: () => ((this.allRuns = true), this.render()) }, `Show ${all.length}`) : null,
      ),
      h(
        "div",
        { class: "tbl" },
        h(
          "table",
          {},
          h("thead", {}, h("tr", {}, h("th", {}, "Started"), h("th", {}, "Version"), h("th", {}, "Result"), h("th", {}, "Clean"), h("th", {}, "Went to"), h("th", { class: "num" }, "Time"), h("th", { class: "num", title: "At API prices, as Claude Code counted it" }, "Cost"), h("th", {}))),
          h(
            "tbody",
            {},
            ...runs.map((r) =>
              h(
                "tr",
                {},
                h("td", { class: "c2" }, ago(r.started_ms)),
                h("td", { class: "mono" }, `v${r.version}`),
                h("td", { class: r.result === "published" ? "ok" : r.result === "failed" ? "bad" : "" }, RESULT[r.result], r.started_by !== "manual" ? h("span", { class: "c3" }, ` · ${STARTED[r.started_by]}`) : null),
                h("td", { class: r.clean ? "ok" : "c3", title: r.unclean?.map((u) => UNCLEAN[u]).join(", ") || false }, r.clean === undefined ? "—" : r.clean ? "✓ Clean" : UNCLEAN[r.unclean?.[0] ?? "not_published"]),
                h(
                  "td",
                  { class: "mono" },
                  // Only an https address is a link.
                  r.published?.url?.startsWith("https://")
                    ? h("a", { href: r.published.url, target: "_blank", rel: "noreferrer" }, r.published.to)
                    : r.output
                      ? h("span", { title: r.output }, r.output.split("/").pop())
                      : (r.published?.to ?? r.branch),
                ),
                h("td", { class: "mono num" }, duration(r.started_ms, r.ended_ms)),
                h("td", { class: "mono num" }, r.cost_usd === undefined ? "—" : dollars(r.cost_usd)),
                h(
                  "td",
                  { class: "act" },
                  r.started_by === "replay" && r.result !== "running" && r.result !== "failed"
                    ? h("button", { class: "btn", type: "button", "data-compare": r.id, disabled: this.mode !== "view", onclick: () => this.compare(r.id) }, "Compare")
                    : null,
                  // A finished run you corrected: what you changed can become the recipe's.
                  r.session && r.unclean?.some((u) => CORRECTED.includes(u))
                    ? h("button", { class: "btn", type: "button", "data-teach": r.id, disabled: this.mode !== "view", onclick: () => this.teach(r.session!) }, "Teach")
                    : null,
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  /** Opens the Run form (also from the hatch flow's Test run). */
  /** `test`: the hatch flow's Test run, counted apart from runs by hand. */
  startRun(test = false): void {
    this.runForm.test = test;
    this.runForm.replay = false;
    if (!this.got) {
      this.runWhenLoaded = true;
      return;
    }
    if (!this.runForm.repo) {
      const source = this.got?.source?.session;
      this.runForm.repo = (source && this.actions.folderOf(source)) || (this.got?.taskling.place !== "folder" && this.got?.added_from) || "";
    }
    this.mode = "run";
    this.error = null;
    this.render();
  }

  private runView(t: Taskling): Child[] {
    const form = this.runForm;
    const folder = t.place === "folder";
    const field = (label: string, id: string, value: string, placeholder: string, set: (v: string) => void, hint = "") =>
      h(
        "label",
        { class: "fld" },
        h("span", { class: "c3" }, label),
        Object.assign(h("input", { type: "text", id, placeholder, spellcheck: "false", oninput: (e) => set((e.target as HTMLInputElement).value) }), { value }),
        hint ? h("span", { class: "c3 small" }, hint) : null,
      );
    const start = () => {
      if (this.starting) return; // a double click starts one run
      this.starting = true;
      this.error = null;
      this.render();
      const inputs = Object.fromEntries(Object.entries(form.inputs).filter(([, v]) => v.trim() !== ""));
      // `form.repo` is the folder it works in, for either kind.
      const where = folder ? { folder: form.repo.trim() } : { repo: form.repo.trim(), ...(form.base.trim() ? { base: form.base.trim() } : {}) };
      const rest = form.replay
        ? { started_by: "replay" as const }
        : { ...where, ...(form.note.trim() ? { note: form.note.trim() } : {}), started_by: form.test ? ("test" as const) : ("manual" as const) };
      this.daemon
        // The version on screen: a run of a recipe edited elsewhere meanwhile is refused.
        .call("run.start", { taskling: t.name, inputs, version: t.version, ...rest })
        .then((started) => {
          this.mode = "view";
          form.note = "";
          if (!this.dead) this.actions.ran(started.session, folder);
        })
        .catch((error: Error) => {
          this.error = error.message;
        })
        .finally(() => {
          this.starting = false;
          this.render();
        });
    };
    return [
      h(
        "div",
        { class: "fld" },
        h("h2", {}, "Run"),
        folder
          ? h(
              "p",
              {},
              `Runs in a new terminal, in the folder below. Each run writes in a new folder of its own there, like ${t.name}-${stamp(new Date())}, and asks you before editing files anywhere else. The first time, Claude Code asks whether you trust the folder.`,
            )
          : form.replay
            ? h("p", {}, "Runs in its own worktree, in a new terminal. Nothing is published. When it's done, its page compares what it did with what your session did.")
            : h(
              "p",
              {},
              `Runs in its own worktree and branch, in a new terminal. Tasklings publishes its work only after you approve the commit, ${t.publish === "branch" ? "straight onto the branch it started from" : "as a draft pull request"}.`,
            ),
      ),
      t.tools.browser?.sites.length
        ? h("p", { class: "flat c2", id: "run-browser" }, `Uses your Chrome on ${t.tools.browser.sites.join(", ")}: keep Chrome open with Claude in Chrome connected, and stay nearby, as it may ask you things.`)
        : null,
      folder || !this.got?.source ? null : this.startFrom(t.name),
      folder
        ? field("Folder", "run-folder", form.repo, "/path/to/a/folder", (v) => (form.repo = v))
        : form.replay
          ? null
          : field("Repository folder", "run-repo", form.repo, "/path/to/your/repo", (v) => (form.repo = v)),
      folder || form.replay ? null : field("Start from branch", "run-base", form.base, "the repository's current branch", (v) => (form.base = v)),
      ...(t.inputs ?? []).map((input) =>
        // Its hint can be a sentence: under the box, where it wraps.
        field(input.name, `run-input-${input.name}`, form.inputs[input.name] ?? "", "", (v) => (form.inputs[input.name] = v), inputHint(input)),
      ),
      form.replay ? null : (() => {
        const note = h("textarea", { id: "run-note", rows: "3", maxlength: String(NOTE_MAX), placeholder: "Optional. Why you're running it, or anything to do differently this time.", oninput: (e) => (form.note = (e.target as HTMLTextAreaElement).value) }) as HTMLTextAreaElement;
        note.value = form.note;
        return h("label", { class: "fld" }, h("span", { class: "c3" }, "Note for this run"), note, h("span", { class: "c3 small" }, "Added to what Claude reads after the recipe."));
      })(),
      h(
        "div",
        { class: "pfoot" },
        h("span", { class: "grow" }),
        h("button", { class: "btn", type: "button", onclick: () => ((this.mode = "view"), (this.error = null), this.render()) }, "Cancel"),
        h("button", { class: "btn primary", type: "button", id: "start-run", disabled: this.starting || (form.replay && !(this.origin && "start" in this.origin)), onclick: start }, this.starting ? "Starting…" : form.replay ? "Start replay" : "Start run"),
      ),
    ];
  }

  /** Where a run starts: a branch as it is now, or where the session it was
   * hatched from did. */
  private startFrom(name: string): HTMLElement {
    const form = this.runForm;
    const pick = (replay: boolean) => {
      form.replay = replay;
      this.error = null;
      if (replay && !this.origin)
        this.daemon
          .call("taskling.origin", { name })
          .then((got) => (this.origin = got))
          .catch((error: Error) => (this.origin = { problem: error.message }))
          .finally(() => this.render());
      this.render();
    };
    const option = (replay: boolean, id: string, label: string) =>
      h("label", { class: "check" }, h("input", { type: "radio", name: "run-from", id, checked: form.replay === replay, onchange: () => pick(replay) }), label);
    const o = this.origin;
    return h(
      "div",
      { class: "fld", role: "radiogroup", "aria-label": "Start from" },
      h("span", { class: "c3" }, "Start from"),
      option(false, "from-branch", "A branch, as it is now"),
      option(true, "from-session", "Where your session started, to compare the two"),
      !form.replay
        ? null
        : !o
          ? h("p", { class: "c3 small" }, "Finding the commit…")
          : "problem" in o
            ? h("p", { class: "note bad", role: "alert" }, `Can't replay it: ${o.problem}.`)
            : h(
                "p",
                { class: "c2 small", id: "origin" },
                h("code", {}, o.start.slice(0, 7)),
                ` “${o.subject}” in ${o.repo}, ${ago(o.started_ms)}. Changes you hadn't committed then aren't included.`,
                o.committed ? null : " Your session committed nothing, so you'll only see what the replay did.",
              ),
    );
  }

  /** Opens a replay beside the session it repeats. */
  compare(id: string): void {
    this.compared = { id, got: null };
    this.mode = "compare";
    this.error = null;
    this.render();
    this.daemon
      .call("run.compare", { id })
      .then((got) => {
        if (this.compared?.id === id) this.compared.got = got;
      })
      .catch((error: Error) => {
        this.error = error.message;
        this.mode = "view";
      })
      .finally(() => this.render());
  }

  private compareView(): Child[] {
    const got = this.compared?.got;
    const back = h("div", { class: "pfoot" }, h("span", { class: "grow" }), h("button", { class: "btn", type: "button", id: "compare-close", onclick: () => ((this.mode = "view"), this.render()) }, "Close"));
    if (!got) return [h("h2", {}, "Replay and session"), h("p", { class: "c3" }, "Comparing…"), back];
    const theirs = got.session?.files ?? [];
    const files = [...new Set([...theirs, ...got.replay.files])].sort();
    const mark = (there: boolean) => h("td", { class: there ? "ok" : "c3" }, there ? "Changed" : "—");
    const same = got.session !== null && got.patch === "";
    return [
      h(
        "section",
        { id: "compare" },
        h("h2", {}, "Replay and session"),
        h("p", { class: "flat c2" }, "Both started from ", h("code", {}, got.start.slice(0, 7)), ` “${got.subject}”.`),
        got.replay.uncommitted ? h("p", { class: "note" }, "The replay left changes it didn't commit; they aren't counted here.") : null,
        files.length
          ? h(
              "div",
              { class: "tbl" },
              h(
                "table",
                {},
                h("thead", {}, h("tr", {}, h("th", {}, "File"), got.session ? h("th", {}, "Your session") : null, h("th", {}, "Replay"))),
                h("tbody", {}, ...files.map((f) => h("tr", {}, h("td", { class: "mono" }, f), got.session ? mark(theirs.includes(f)) : null, mark(got.replay.files.includes(f))))),
              ),
            )
          : h("p", { class: "flat c2" }, "Neither committed a change."),
      ),
      same
        ? files.length
          ? h("p", { class: "flat ok", id: "compare-same" }, "They ended with exactly the same files.")
          : null
        : got.patch === ""
          ? null
          : h(
              "section",
              {},
              h("h2", {}, got.session ? "Where they differ" : "What the replay changed"),
              got.session ? h("p", { class: "flat c2" }, "Lines marked − are only in your session's result, + only in the replay's. Different wording can be fine; a missing file or step usually isn't.") : null,
              h("pre", { class: "diff whole" }, ...patchLines(got.patch), got.truncated ? "\n… (cut short)" : ""),
            ),
      back,
    ];
  }

  private startEdit(t: Taskling): void {
    this.draft = { steps: [...t.steps], rules: (t.rules ?? []).map((r) => r.text), done_when: t.done_when, publish: t.publish ?? "pr", model: t.model ?? "", sites: [...(t.tools.browser?.sites ?? [])], actions: t.tools.browser?.actions ?? "ask", connectors: [...(t.tools.connectors ?? [])] };
    this.mode = "edit";
    this.render();
  }

  private editView(t: Taskling): Child[] {
    const list = (items: string[], label: string, prose = false) =>
      h(
        "div",
        { class: "recipe" },
        ...items.map((text, i) => {
          const name = { "data-key": `${label}-${i}`, "aria-label": `${label} ${i + 1}` };
          const line = () => Object.assign(h("input", { type: "text", ...name, oninput: (e) => (items[i] = (e.target as HTMLInputElement).value) }), { value: text });
          const input = prose ? paragraph(text, name, (typed) => (items[i] = typed)) : line();
          return h(
            "div",
            { class: "rstep" },
            h("span", { class: "n" }, String(i + 1)),
            h("span", {}),
            input,
            h("button", { class: "icon", type: "button", "aria-label": `Remove ${label} ${i + 1}`, onclick: () => (items.splice(i, 1), this.render()) }, "×"),
          );
        }),
        h("p", {}, h("button", { class: "btn", type: "button", onclick: () => (items.push(""), this.render()) }, `Add ${label}`)),
      );
    const done = paragraph(this.draft.done_when, { "aria-label": "Done when" }, (text) => (this.draft.done_when = text));
    const model = h("select", { id: "edit-model", "aria-label": "Model", onchange: (e) => (this.draft.model = (e.target as HTMLSelectElement).value) }) as HTMLSelectElement;
    // One set by hand in the file (a full name) stays a choice.
    const own = t.model && !MODELS.some(([alias]) => alias === t.model) ? [t.model] : [];
    for (const value of ["", ...MODELS.map(([alias]) => alias), ...own]) model.append(h("option", { value }, modelName(value)));
    model.value = this.draft.model;
    const save = () =>
      this.act(async () => {
        const rules = this.draft.rules.map((s) => s.trim()).filter(Boolean);
        const edited: Taskling = {
          ...t,
          steps: this.draft.steps.map((s) => s.trim()).filter(Boolean),
          // A rule kept as it was keeps where it was learned from.
          rules: rules.map((text) => t.rules?.find((r) => r.text === text) ?? { text }),
          done_when: this.draft.done_when.trim(),
          publish: this.draft.publish,
          tools: { ...t.tools, browser: browserEdited(this.draft.sites, this.draft.actions), connectors: this.draft.connectors },
        };
        if (!edited.tools.browser) delete edited.tools.browser;
        if (!this.draft.connectors.length) delete edited.tools.connectors;
        if (this.draft.model) edited.model = this.draft.model;
        else delete edited.model;
        const saved = await this.daemon.call("taskling.save", { name: t.name, taskling: edited });
        if (saved.export_error) this.warning = saved.export_error;
      });
    return [
      h("div", { class: "fld" }, h("h2", {}, "Steps"), h("p", {}, "Saving makes a new version; the old one is kept."), list(this.draft.steps, "step", true)),
      h("div", { class: "fld" }, h("h2", {}, "Rules"), list(this.draft.rules, "rule", true)),
      h("div", { class: "fld" }, h("h2", {}, "Done when"), done),
      h("div", { class: "fld" }, h("h2", {}, "Model"), h("p", {}, "What its runs use. A smaller one costs less; check that it still does the job."), model),
      t.place === "folder"
        ? null
        : h(
            "div",
            { class: "fld" },
            h("h2", {}, "Publishes"),
            h("p", {}, "What happens to work you approve in a run."),
            h(
              "div",
              { class: "opts", role: "radiogroup", "aria-label": "Publishes" },
              ...(Object.keys(PUBLISH) as Publish[]).map((mode) =>
                h(
                  "label",
                  {},
                  Object.assign(h("input", { type: "radio", name: "publish", value: mode, onchange: () => (this.draft.publish = mode) }), {
                    checked: this.draft.publish === mode,
                  }),
                  h("span", {}, PUBLISH[mode]),
                ),
              ),
            ),
          ),
      t.tools.connectors?.length
        ? h(
            "div",
            { class: "fld", id: "edit-connectors" },
            h("h2", {}, "Your connectors"),
            h("p", {}, "What its runs may read without asking."),
            h(
              "div",
              { class: "opts" },
              ...t.tools.connectors.map((tool) =>
                h(
                  "label",
                  {},
                  Object.assign(
                    h("input", {
                      type: "checkbox",
                      value: tool,
                      onchange: (e) => (this.draft.connectors = t.tools.connectors!.filter((x) => (x === tool ? (e.target as HTMLInputElement).checked : this.draft.connectors.includes(x)))),
                    }),
                    { checked: this.draft.connectors.includes(tool) },
                  ),
                  h("span", {}, connectorsText([tool])),
                ),
              ),
            ),
          )
        : null,
      h(
        "div",
        { class: "fld", id: "edit-browser" },
        h("h2", {}, "Your browser"),
        h("p", {}, "Sites its runs may use in your Chrome, through Claude in Chrome. Reading pages there doesn't ask; going anywhere else asks. With no sites, its runs get no browser."),
        list(this.draft.sites, "site"),
        h(
          "div",
          { class: "opts", role: "radiogroup", "aria-label": "Clicks, typing and scripts" },
          ...(
            [
              ["ask", "Ask before clicks, typing and scripts"],
              ["allow", "Allow clicks, typing and scripts on these sites"],
            ] as const
          ).map(([value, label]) =>
            h(
              "label",
              {},
              Object.assign(h("input", { type: "radio", name: "browser-actions", value, onchange: () => (this.draft.actions = value) }), { checked: this.draft.actions === value }),
              h("span", {}, label),
            ),
          ),
        ),
      ),
      h(
        "div",
        { class: "pfoot" },
        h("span", { class: "grow" }),
        h("button", { class: "btn", type: "button", onclick: () => ((this.mode = "view"), (this.error = null), this.render()) }, "Cancel"),
        h("button", { class: "btn primary", type: "button", id: "save", onclick: () => void save() }, "Save"),
      ),
    ];
  }

  private lookView(t: Taskling): Child[] {
    const look = this.look ?? this.lookOf(t);
    return [
      h(
        "div",
        { class: "look" },
        h("div", { class: "stage" }, svg(drawn(look))),
        h("div", { class: "picks" }, ...lookPicks(look, (next) => ((this.look = next), this.render())), h("p", { class: "c3" }, "Only the look changes.")),
      ),
      h(
        "div",
        { class: "pfoot" },
        h("span", { class: "grow" }),
        h("button", { class: "btn", type: "button", onclick: () => ((this.mode = "view"), this.render()) }, "Cancel"),
        h("button", { class: "btn primary", type: "button", id: "save-look", onclick: () => void this.act(async () => void (await this.daemon.call("taskling.look", { name: t.name, look }))) }, "Save look"),
      ),
    ];
  }

  private startShare(t: Taskling): void {
    const from = this.got!.source && t.place !== "folder" ? this.actions.folderOf(this.got!.source.session) : null;
    this.share = { repo: this.share.repo || this.got!.added_from || from || "", preview: null };
    this.wrote = null;
    this.error = null;
    this.mode = "share";
    this.render();
    this.root.querySelector<HTMLInputElement>("#share-repo")?.focus();
  }

  /** Sharing: the repository, then the exact file, then writing it. */
  private shareView(t: Taskling): Child[] {
    const { preview } = this.share;
    const look = async () => {
      this.error = null;
      try {
        this.share.preview = await this.daemon.call("share.preview", { name: t.name, repo: this.share.repo.trim() });
      } catch (error) {
        this.share.preview = null;
        this.error = (error as Error).message;
      }
      this.render();
    };
    const write = (p: NonNullable<typeof preview>) =>
      void this.act(async () => {
        this.wrote = (await this.daemon.call("share.write", { name: t.name, repo: p.repo, text: p.text, replaces: p.replaces })).path;
      });
    const input = Object.assign(
      h("input", {
        type: "text",
        id: "share-repo",
        "aria-label": "Repository",
        placeholder: "Repository, e.g. ~/code/project",
        spellcheck: "false",
        // Another place: what's shown below no longer says what would be written.
        oninput: (e) => {
          this.share.repo = (e.target as HTMLInputElement).value;
          this.share.preview = null;
          this.root.querySelector("#share-preview")?.remove();
          this.root.querySelector("#share-write")?.setAttribute("disabled", "");
        },
        onkeydown: (e) => (e as KeyboardEvent).key === "Enter" && void look(),
      }),
      { value: this.share.repo },
    );
    return [
      h(
        "div",
        { class: "fld" },
        h("h2", {}, "Share through a repository"),
        h("p", {}, "Writes the recipe into the repository for you to commit. Its schedule, its runs and the session it came from stay here."),
        h("div", { class: "newterm wide" }, input, h("button", { class: "btn", type: "button", id: "share-look", onclick: () => void look() }, "Show the file")),
      ),
      preview
        ? h(
            "div",
            { class: "fld", id: "share-preview" },
            h("p", { class: "mono c3 fpath" }, preview.path),
            preview.ignored ? h("p", { class: "flat warn", id: "share-ignored" }, "Git ignores this file here, so committing won't include it. Add it with ", h("span", { class: "mono" }, "git add -f"), ", or change the ignore rule.") : null,
            preview.personal.length ? h("p", { class: "flat warn", id: "share-personal" }, "It names your home folder, which others will see and won't have: ", h("span", { class: "mono" }, preview.personal.map((l) => l.trim()).join(" ")), " Edit the recipe first if that matters.") : null,
            preview.same ? h("p", { class: "flat c2" }, "That file already has this recipe.") : preview.replaces !== null ? h("p", { class: "flat c2" }, "It replaces the file there now:") : null,
            preview.replaces !== null ? diffBlock(preview.replaces.trimEnd().split("\n"), preview.text.trimEnd().split("\n")) : h("pre", { class: "code" }, preview.text),
          )
        : null,
      h(
        "div",
        { class: "pfoot" },
        h("span", { class: "grow" }),
        h("button", { class: "btn", type: "button", onclick: () => ((this.mode = "view"), (this.error = null), this.render()) }, "Cancel"),
        h("button", { class: "btn primary", type: "button", id: "share-write", disabled: !preview || preview.same, onclick: () => this.share.preview && write(this.share.preview) }, "Write the file"),
      ),
    ];
  }

  private removeView(t: Taskling): Child[] {
    const remove = () =>
      void this.act(async () => {
        await this.daemon.call("taskling.remove", { name: t.name });
        this.dispose();
        this.actions.removed();
      });
    return [
      h(
        "div",
        { class: "fld confirm", role: "alertdialog", "aria-label": `Remove ${t.name}` },
        h("h2", {}, `Remove ${t.name}?`),
        h("p", {}, "Deletes its spec, versions and the skill files Tasklings made. Your own skills are untouched."),
        h(
          "div",
          { class: "range" },
          h("button", { class: "btn", type: "button", onclick: () => ((this.mode = "view"), this.render()) }, "Keep it"),
          h("button", { class: "btn danger", type: "button", id: "confirm-remove", onclick: remove }, "Remove"),
        ),
      ),
    ];
  }
}
