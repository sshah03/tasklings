// A taskling's page: its recipe, its versions, its runs and what it exports,
// with Run (in its own worktree, in a new terminal) and Edit (a direct spec
// edit, a new version) on it, and the rest in its More menu. What's rarely
// read is folded; a form takes the page over. Nothing uses a browser dialog.

import { defaultLook, drawn, safeLook } from "../common/mascot.js";
import type { Look } from "../common/mascot.js";
import type { Automation, Browser, ExportFile, Fire, SessionEntry, Loosening, Methods, Place, Publish, Section, Slot, StartedBy, Taskling, Unclean, Weekday } from "../common/protocol.js";
import type { Daemon } from "../rpc.js";
import { h, paragraph, patchLines, svg, sentence } from "./elements.js";
import type { Child } from "./elements.js";
import { ago, dollars, resultText } from "./home.js";
import { lookPicks, mascot } from "./look.js";
import { inline } from "./prose.js";

type Got = Methods["taskling.get"]["result"];

/** How each publish mode reads to the user. */
const PUBLISH: Record<Publish, string> = {
  pr: "Draft pull request",
  branch: "Push to the starting branch, no pull request",
};

/** The parts of a recipe that say what its runs may do (a taskling, or a hatch's final draft). */
interface Grants {
  never: { commands: string[]; paths: string[] };
  checkpoints?: { before: string[] }[];
  publish?: Publish | null;
  place?: Place;
  tools?: { browser?: Browser; connectors?: string[] };
}

/** What a recipe's runs may do in the user's Chrome. Once clicks are allowed
 * they're allowed on whatever page is open, so it doesn't say "there". */
export function browserText(b: Browser): string {
  const acts = b.actions === "allow" ? "Reading, clicking, typing and running scripts don't ask." : "Reading doesn't ask. Clicks, typing and scripts ask each time.";
  return `Your Chrome, signed in as you. Opens ${b.sites.join(", ")} without asking, and asks before any other site. ${acts}`;
}

/** A connector tool's connector and what it does: "Google Calendar", "list events". */
function connectorTool(tool: string): [string, string] {
  const [server = "", name = ""] = tool.replace(/^mcp__claude_ai_/, "").split("__");
  return [server.replace(/_+/g, " "), name.replace(/([a-z0-9])([A-Z])/g, "$1 $2").replace(/[_-]+/g, " ").toLowerCase()];
}

/** Connector tools by connector, as people know them: "Google Calendar (list events), Gmail (search threads)". */
export function connectorsText(tools: string[]): string {
  const by = new Map<string, string[]>();
  for (const [server, words] of tools.map(connectorTool)) by.set(server, [...(by.get(server) ?? []), words]);
  return [...by].map(([server, names]) => `${server} (${names.join(", ")})`).join(", ");
}

/** Why a recipe's runs can't be automated yet, or null. */
export function attended(sites: string[], reads: string[]): string | null {
  const why = [reads.length ? "reads from your connectors" : "", sites.length ? "uses your browser" : ""].filter(Boolean);
  return why.length ? `Can't be automated yet, because it ${why.join(" and ")}.` : null;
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

/** Commands only Tasklings performs, after the user approves (the guard's
 * `PUBLISHING`): a run's agent is refused them, so they aren't asked about,
 * and the Publishes row covers them. */
const PUBLISHING = /^(git (push|subtree push|send-pack)|jj git push|gh pr (create|new|merge|close))\b/;

/** What a taskling's runs may do, in one table: on its page, before it's
 * hatched or added, and when automating it. `allowed` is what a run
 * pre-approves; `unattended`, that nobody will be there to ask. A row with
 * nothing to say is left out. */
export function permissionsTable(t: Grants, allowed: string[], mode: string | null, unattended = false): HTMLElement {
  const mono = (items: string[]) => h("span", { class: "mono" }, items.join(", "));
  const asks = (t.checkpoints ?? []).flatMap((c) => c.before).filter((p) => !PUBLISHING.test(p));
  // What the guard stops at in every run.
  const always = `${t.tools?.connectors?.length ? "any other MCP tool, " : ""}Mac-wide installs, searches of private folders, and commands Tasklings can't check`;
  const never = [...t.never.commands, ...t.never.paths];
  const row = (label: string, ...value: Child[]) => h("tr", {}, h("td", {}, label), h("td", {}, ...value));
  return h(
    "table",
    { class: "kv", id: "permissions" },
    h(
      "tbody",
      {},
      row(
        "Works in",
        t.place === "folder"
          ? `A new folder inside the one you pick. Changing files anywhere else ${unattended ? "is refused" : "asks first"}. Scripts and other programs it runs aren't checked, and have your access to files and the network.`
          : "Its own worktree, with your access to files and the network. It isn't sandboxed.",
      ),
      allowed.length ? row("Pre-approved", mono(allowed)) : null,
      row(unattended ? "Refuses" : "Asks first", ...(asks.length ? [mono(asks), `, ${always}`] : [capital(always)])),
      never.length ? row("Never", mono(never)) : null,
      row("Everything else", ...otherwise(mode, unattended)),
      t.place === "folder" ? null : row("Publishes", t.publish === "branch" ? "A push to the starting branch, after you approve. No pull request." : "A draft pull request, after you approve."),
      t.tools?.browser?.sites.length ? row("Browser", browserText(t.tools.browser)) : null,
      t.tools?.connectors?.length
        ? row("Connectors", `Reads ${connectorsText(t.tools.connectors)} as you, without asking.`)
        : null,
    ),
  );
}

/** The same in a few words, for the folded row. */
function permissionsBrief(t: Taskling): string {
  return [
    t.place === "folder" ? "New folder each run" : PUBLISH[t.publish ?? "pr"].split(",")[0]!,
    t.tools.browser?.sites.length ? "Chrome" : "",
    ...new Set((t.tools.connectors ?? []).map((tool) => connectorTool(tool)[0])),
  ]
    .filter(Boolean)
    .join(", ");
}

/** What happens to a call nothing above covers, by the Claude Code
 * permission mode runs start in, with a warning where an unattended run
 * would stop, or none could work. */
function otherwise(mode: string | null, unattended: boolean): Child[] {
  const stops = (text: string) => h("span", { class: "warn own-line", id: "mode-warning" }, text);
  switch (mode) {
    case "auto":
      return ["Claude Code's auto mode decides."];
    case "dontAsk":
      return ["Refused, because your Claude Code mode is dontAsk."];
    case "plan":
      return [stops("Claude Code starts in plan mode. A run can't change files until you switch, and can't run unattended.")];
    case null:
      return ["Your Claude Code permission mode decides."];
    default:
      return ["Claude Code asks you, unless your settings allow it.", unattended ? stops("An unattended run stops if Claude Code has to ask.") : null];
  }
}

/** What a recipe says to do, drawn the same on its page, before it's
 * hatched and before it's added. */
export function recipeBody(t: { steps: string[]; rules?: { text: string }[]; done_when: string; inputs?: { name: string; default: string; from?: string }[]; model?: string }): HTMLElement[] {
  const section = (title: string, ...children: Child[]) => h("section", {}, h("h2", {}, title), ...children);
  return [
    section("Steps", h("ol", { class: "steps" }, ...t.steps.map((step) => h("li", {}, h("span", {}, ...inline(step)))))),
    t.rules?.length ? section("Rules", bullets(t.rules.map((r) => r.text))) : null,
    section("Done when", h("p", { class: "flat" }, ...inline(t.done_when))),
    t.inputs?.length
      ? section("Inputs", h("table", { class: "kv" }, h("tbody", {}, ...t.inputs.map((i) => h("tr", {}, h("td", { class: "mono" }, `{${i.name}}`), h("td", {}, inputHint(i)))))))
      : null,
    t.model ? section("Model", h("p", { class: "flat" }, modelName(t.model))) : null,
  ].filter((e): e is HTMLElement => e !== null);
}

/** Sentences from a recipe, one to a line. */
export function bullets(items: string[]): HTMLElement {
  return h("ul", { class: "bullets" }, ...items.map((text) => h("li", {}, ...inline(text))));
}

/** The gh commands a run would stop at, or null. */
export function ghWrites(commands: string[] | null | undefined, after: string): HTMLElement | null {
  if (!commands?.length) return null;
  return h("p", { class: "flat warn", id: "gh-writes" }, ...inline(`Runs can't write with gh, so a run stops at ${commands.map((c) => `\`${c}\``).join(", ")}. ${after}`.trim()));
}

/** One row of a form: its label on the left, its controls on the right. */
function formRow(label: string, id: string | null, ...children: Child[]): HTMLElement {
  return h("div", { class: "frow" }, id ? h("label", { for: id }, label) : h("span", { class: "lab" }, label), h("div", {}, ...children));
}

/** A form's text box. */
function box(id: string, value: string, placeholder: string, set: (v: string) => void, type = "text"): HTMLElement {
  return Object.assign(h("input", { type, id, placeholder, spellcheck: "false", oninput: (e) => set((e.target as HTMLInputElement).value) }), { value });
}

/** An input's row: its default shows in the box; where an empty one comes
 * from can be a sentence, so it goes under it. */
function inputRow(input: { name: string; default: string; from?: string }, id: string, values: Record<string, string>): HTMLElement {
  const under = !input.default && input.from ? inputHint(input) : null;
  return formRow(input.name, id, box(id, values[input.name] ?? "", under ? "" : inputHint(input), (v) => (values[input.name] = v)), under ? h("p", { class: "c3 small" }, under) : null);
}

/** Whether clicks, typing and scripts ask, when editing and before hatching. */
export function browserChoice(now: Browser["actions"], set: (value: Browser["actions"]) => void): HTMLElement {
  const choices = [
    ["ask", "Ask before clicks, typing and scripts"],
    ["allow", "Allow clicks, typing and scripts without asking"],
  ] as const;
  return h(
    "div",
    { class: "opts", role: "radiogroup", "aria-label": "Clicks, typing and scripts" },
    ...choices.map(([value, label]) =>
      h("label", {}, Object.assign(h("input", { type: "radio", name: "browser-actions", value, onchange: () => set(value) }), { checked: now === value }), h("span", {}, label)),
    ),
  );
}

/** Models to pick from: Claude Code's aliases, each its latest. */
const MODELS: [string, string][] = [["fable", "Fable"], ["opus", "Opus"], ["sonnet", "Sonnet"], ["haiku", "Haiku"]];
export const modelName = (model?: string): string => (model ? (MODELS.find(([alias]) => alias === model)?.[1] ?? model) : "Claude Code default");
/** A recipe's parts, as a history row names them. */
export const SECTION: Record<Section, string> = {
  description: "description",
  steps: "steps",
  done_when: "done when",
  inputs: "inputs",
  rules: "rules",
  checkpoints: "commands that ask first",
  never: "never",
  publish: "publishing",
  tools: "tool access",
  assumed: "assumptions",
  trigger: "trigger",
  engine: "agent",
  model: "model",
};
export const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);
const sections = (list: Section[]) => capital(list.map((s) => SECTION[s]).join(", ")) || "No changes";
/** The same parts in a sentence: "the steps, rules and publishing". */
const sectionsInProse = (list: Section[]) => {
  const words = list.map((s) => SECTION[s]);
  if (!words.length) return "the recipe";
  return `the ${words.length > 1 ? `${words.slice(0, -1).join(", ")} and ${words[words.length - 1]}` : words[0]}`;
};
/** When an automated taskling starts: the choice, and its fine print. */
const PLAN_ON = [
  ["once", "Once", "If Tasklings is closed then, it runs when Tasklings next opens."],
  ["schedule", "On a schedule", "A missed time runs once when Tasklings next opens."],
  ["ci", "When CI fails", "Checks your open pull requests every 5 minutes. Runs once per failing commit, while your local branch is at that commit."],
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
  sent_back: "You sent it back",
  typed: "You typed in its terminal",
  interrupted: "You interrupted it",
  declined: "You declined a tool",
  redirect: "You redirected it",
  refused: "An action was refused",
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
/** Starts that didn't happen, as its automation line says them (the ones
 * that did are in Runs), and how many of the latest it lists. */
const MISSED: Record<string, string> = { claimed: "may not have started", skipped: "skipped", failed: "couldn't start" };
const MISSED_SHOWN = 3;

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
  if (input.default) return input.default;
  return input.from ? `If empty, the run uses ${input.from}` : "Required";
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
      return (t.checkpoints ?? []).map((c) => `${c.before.join(", ")} (shows the ${c.show})`);
    case "never":
      return [...t.never.commands.map((c) => `command: ${c}`), ...t.never.paths.map((p) => `path: ${p}`)];
    case "publish":
      return [PUBLISH[t.publish ?? "pr"]];
    case "tools":
      return [
        ...t.tools.allow,
        ...(t.tools.browser?.sites ?? []).map((site) => `Chrome on ${site}`),
        ...(t.tools.browser?.actions === "allow" ? ["clicks, typing and scripts in Chrome without asking"] : []),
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
  differs: "Changed on disk. The next save overwrites it.",
  missing: "Not written yet",
  unreadable: "Can't be read",
};
/** What removing one deletes. */
const REMOVES = "Deletes its recipe, versions, run history and the skill files Tasklings made. Your own skills are untouched.";
/** The heading a form puts in place of the page's. */
const TITLE: Record<Exclude<Mode, "view" | "remove">, (name: string, version: number) => string> = {
  run: (n) => `Run ${n}`,
  edit: (n) => `Edit ${n}`,
  automate: (n, v) => `Automate ${n}, version ${v}`,
  share: (n) => `Share ${n}`,
  look: () => "Change mascot",
  compare: () => "Compare the replay",
  pick: () => "Suggest a change from a session",
};
type Mode = "view" | "share" | "run" | "compare" | "edit" | "look" | "remove" | "automate" | "pick";
/** Forms that end in `footer()`, which shows what went wrong beside the button. */
const WITH_FOOTER: Mode[] = ["run", "edit", "automate", "share", "look", "pick"];
/** What opened each form: focus goes back there when it closes. */
const OPENER: Record<Exclude<Mode, "view">, string> = {
  run: "#run",
  edit: "#edit",
  automate: "#automate, #change-automation",
  share: "#more > summary",
  look: "#more > summary",
  remove: "#more > summary",
  pick: "#more > summary",
  compare: "#more > summary",
};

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
  /** The mode last drawn: a change of it moves the focus. */
  private drawn: Mode = "view";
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
  /** The folded sections that are open, and the More menu, kept across the
   * rebuild a live update makes. */
  private opened = new Set<string>();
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
    document.addEventListener("click", this.outside);
    void this.reload();
  }

  dispose(): void {
    this.dead = true;
    document.removeEventListener("keydown", this.keys);
    document.removeEventListener("click", this.outside);
  }

  /** A click anywhere else closes the More menu. */
  private outside = (e: MouseEvent): void => {
    const menu = this.root.querySelector<HTMLDetailsElement>("#more[open]");
    if (menu && !menu.contains(e.target as Node)) menu.open = false;
  };

  /** ⌘↵ runs it, as the Run button does, and then starts it from the form;
   * Escape leaves a form, except Edit, where it would lose what was typed. */
  private keys = (e: KeyboardEvent): void => {
    const menu = this.root.querySelector<HTMLDetailsElement>("#more[open]");
    if (e.key === "Escape" && menu) {
      menu.open = false;
      menu.querySelector("summary")?.focus();
      return;
    }
    const here = this.root.contains(e.target as Node);
    if (e.key === "Escape" && here && !e.isComposing && this.mode !== "view" && this.mode !== "edit" && !this.starting) {
      this.leave();
      return;
    }
    if (e.key === "Enter" && !e.repeat && here && this.mode === "run" && (MAC ? e.metaKey : e.ctrlKey)) {
      e.preventDefault();
      this.root.querySelector<HTMLButtonElement>("#start-run")?.click();
      return;
    }
    if (e.key === "Enter" && (MAC ? e.metaKey : e.ctrlKey) && this.mode === "view" && this.got && !this.got.paused && this.got.taskling.engine !== "codex") {
      e.preventDefault();
      this.startRun();
    }
  };

  /** Closes a form without doing anything. */
  private leave(): void {
    this.mode = "view";
    this.error = null;
    this.render();
  }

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
              h("p", {}, REMOVES),
              h(
                "div",
                { class: "range" },
                h("button", { class: "btn", type: "button", onclick: () => ((this.confirmBroken = false), this.render()) }, "Cancel"),
                h("button", { class: "btn danger", type: "button", id: "confirm-remove-broken", onclick: () => void this.removeBroken() }, "Remove"),
              ),
            )
          : h(
              "div",
              { class: "range" },
              h("button", { class: "btn", type: "button", id: "retry-load", onclick: () => void this.reload() }, "Try again"),
              h("button", { class: "btn danger", type: "button", id: "remove-broken", onclick: () => ((this.confirmBroken = true), this.render()) }, `Remove ${this.name}…`),
            );
      this.root.replaceChildren(h("div", { class: "page" }, h("div", { class: "detail" }, h("p", { id: "notice", role: this.error ? "alert" : false }, this.error ? sentence(this.error, this.name) : "Loading…"), actions)));
      return;
    }
    const look = this.mode === "look" && this.look ? this.look : this.lookOf(t);
    const viewing = this.mode === "view";
    const paused = this.got?.paused ?? false;
    const header =
      this.mode === "view"
        ? this.headerView(t, look, paused)
        : this.mode === "remove"
          ? null
          : h("div", { class: "dhead form" }, this.mode === "look" ? null : mascot(look, "mini"), h("h1", {}, TITLE[this.mode](t.name, t.version)));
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
                : this.mode === "pick"
                ? [this.pickerView()]
                : this.recipeView(t);
    // A live update rebuilds the page: keep where the user was reading and
    // what they were on, by its id or else its place among the controls.
    const controls = () => [...this.root.querySelectorAll<HTMLElement>(".page :is(button, input, select, textarea, summary)")];
    const before = controls();
    const place = before.indexOf(document.activeElement as HTMLElement);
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
          this.error && !WITH_FOOTER.includes(this.mode) ? h("p", { class: "note bad", role: "alert" }, sentence(this.error, t.name)) : null,
          this.warning ? h("p", { class: "note bad", role: "status" }, sentence(this.warning, t.name)) : null,
          this.wrote && viewing ? h("p", { class: "note", role: "status", id: "wrote" }, "Wrote ", h("span", { class: "mono" }, this.wrote), ". Commit and push it to share it. Others who open that repository in Tasklings will see it on Home.") : null,
          ...body,
        ),
      ),
    );
    const from = this.drawn;
    this.drawn = this.mode;
    if (from !== this.mode) {
      // Not while the user is somewhere else, like the ⌘K palette.
      if (document.activeElement !== document.body) return;
      const first = controls().find((el) => !(el instanceof HTMLInputElement && el.type === "radio" && !el.checked));
      const to = from !== "view" && this.mode === "view" ? this.root.querySelector<HTMLElement>(OPENER[from]) : this.mode === "look" ? this.root.querySelector<HTMLElement>(".picks [aria-pressed=true]") : first;
      to?.focus({ preventScroll: true });
      return;
    }
    const page = this.root.querySelector(".page");
    if (page) page.scrollTop = scrolled;
    const after = controls();
    if (!focused && place >= 0 && after.length === before.length) after[place]?.focus({ preventScroll: true });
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

  /** Who it is, Run and Edit, and the rest in a menu. */
  private headerView(t: Taskling, look: Look, paused: boolean): HTMLElement {
    const pause = () => void this.act(async () => void (await this.daemon.call("taskling.pause", { name: t.name, paused: !paused })));
    const item = (label: string, id: string, onclick: () => void) =>
      h("button", { type: "button", id, onclick: () => (this.opened.delete("more"), onclick()) }, label);
    const note =
      t.engine === "codex"
        ? "This taskling is for Codex. Tasklings only runs Claude Code, so it can't be run or automated here."
        : paused
          ? `New runs are paused. /${t.name} still works in Claude Code.`
          : null;
    return h(
      "div",
      { class: "dhead" },
      mascot(look, "big"),
      h("div", {}, h("h1", {}, t.name, paused ? h("span", { class: "c3 tag" }, "Paused") : null), h("p", {}, t.description), note ? h("p", { class: "note", id: "run-note-why" }, note) : null),
      h(
        "div",
        { class: "acts" },
        paused
          ? h("button", { class: "btn primary", type: "button", id: "pause", onclick: pause }, "Resume")
          : t.engine === "codex"
            ? null
            : h("button", { class: "btn primary", type: "button", id: "run", onclick: () => this.startRun() }, "Run", h("kbd", {}, "⌘↵")),
        h("button", { class: "btn", type: "button", id: "edit", onclick: () => this.startEdit(t) }, "Edit"),
        h(
          "details",
          { class: "menu", ...this.kept("more") },
          h("summary", { class: "btn" }, "More"),
          h(
            "div",
            {},
            item("Suggest a change from a session…", "teach-from", () => ((this.mode = "pick"), (this.error = null), this.render())),
            item("Share…", "share", () => this.startShare(t)),
            item("Change mascot…", "change-look", () => ((this.mode = "look"), (this.look = this.lookOf(t)), this.render())),
            paused || t.engine === "codex" ? null : item("Pause", "pause", pause),
            h("hr"),
            item("Remove…", "remove", () => ((this.mode = "remove"), this.render())),
          ),
        ),
      ),
    );
  }

  /** The attributes of a `<details>` that stays as it was across a rebuild. */
  private kept(id: string): { id: string; open: boolean; ontoggle: (e: Event) => void } {
    return { id, open: this.opened.has(id), ontoggle: (e) => void ((e.target as HTMLDetailsElement).open ? this.opened.add(id) : this.opened.delete(id)) };
  }

  /** A section that's folded until asked for, with what it holds in a few words. */
  private fold(id: string, title: string, note: Child, ...children: Child[]): HTMLElement {
    return h("details", { class: "fold", ...this.kept(id) }, h("summary", {}, h("h2", {}, title), typeof note === "string" ? h("span", { class: "c3" }, note) : note), h("div", {}, ...children));
  }

  private recipeView(t: Taskling): Child[] {
    const got = this.got!;
    return [
      this.automationView(t),
      // A step a run can't do: it would stop there.
      ghWrites(got.gh_writes, "Do that step yourself, or edit the recipe."),
      ...this.suggestionsView(t),
      // How it has been going, then what it does.
      this.runsSection(t),
      ...recipeBody(t),
      h(
        "div",
        { class: "folds" },
        this.fold("may", "Permissions", permissionsBrief(t), permissionsTable(t, got.allowed, got.mode)),
        t.assumed?.length ? this.fold("assumed", "Assumptions", String(t.assumed.length), bullets(t.assumed)) : null,
        this.historySection(t, got.source ?? null),
        this.exportsSection(),
      ),
    ].filter((e): e is HTMLElement => e !== null);
  }

  /** The skill files made from the recipe: the recipe above says what they
   * do, so only a copy that doesn't match says so while folded. */
  private exportsSection(): HTMLElement {
    const { files, dropped_tools } = this.got!.exports;
    const roots = [...new Set(files.map((f) => f.root))];
    const tab = roots.includes(this.exportTab) ? this.exportTab : (roots[0] ?? "claude");
    const off = files.find((f) => f.on_disk !== "same");
    return this.fold(
      "exports",
      "Skill files",
      off ? h("span", { class: "warn" }, ON_DISK[off.on_disk]) : null,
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
          h("p", { class: "mono c3 fpath" }, f.path),
          // The heading says it for a single file.
          files.length === 1 && off && !f.problem ? null : h("p", { class: f.on_disk === "same" ? "flat c3" : "flat warn" }, ON_DISK[f.on_disk], f.problem ? ` (${f.problem})` : ""),
          h("pre", { class: "code" }, f.text),
        ]),
      dropped_tools.length ? h("p", { class: "flat c3" }, `The skill doesn't pre-approve these, since Tasklings only checks commands in its own runs: ${dropped_tools.join(", ")}.`) : null,
    );
  }

  /** When it starts, in a line, and what's wrong with that. Null for a Codex
   * skill, which Tasklings never starts. */
  private automationView(t: Taskling): HTMLElement | null {
    const a = this.got!.automation;
    const auto = a.automation;
    if (!auto && !a.error && t.engine === "codex") return null;
    const link = (label: string, id: string, onclick: () => void) => h("button", { class: "link", type: "button", id, onclick }, label);
    const off = () => link("Turn off", "unautomate", () => void this.act(async () => void (await this.daemon.call("automation.clear", { name: t.name }))));
    const line = (text: Child[], ...actions: Child[]) => h("div", { class: "line" }, h("p", { class: "flat" }, ...text), h("span", { class: "range" }, ...actions));
    const view = (...children: Child[]) => h("section", { id: "automation", "aria-label": "Automation" }, ...children);
    if (a.error) return view(line([h("span", { class: "bad" }, `Automation is blocked: ${a.error}`)], off()));
    if (!auto) {
      const why = attended(t.tools.browser?.sites ?? [], t.tools.connectors ?? []);
      if (this.got!.paused) return null;
      return view(line(["Runs when you start it.", why ? h("span", { class: "c2", id: "attended" }, ` ${why}`) : null], why ? null : link("Automate…", "automate", () => this.startAutomate(t))));
    }
    const mono = (text: string) => h("span", { class: "mono" }, text);
    const at = "once" in auto.when ? `once, ${onceText(auto.when.once)},` : "schedule" in auto.when ? when(auto.when.schedule) : null;
    const where = at
      ? auto.folder
        ? [`Runs ${at} in `, mono(auto.folder), "."]
        : [`Runs ${at} in `, mono(auto.repo ?? ""), " from ", mono(auto.base), "."]
      : ["Runs when a required check fails on one of your pull requests in ", mono(auto.repo ?? ""), "."];
    const clean = this.got!.stats.clean;
    const missed = a.fires.filter((f) => f.outcome in MISSED).slice(0, MISSED_SHOWN);
    const note = (cls: string, id: string | false, ...text: Child[]) => h("p", { class: `flat ${cls}`, id }, ...text);
    return view(
      line([...where, "schedule" in auto.when && a.due_next && !this.got!.paused && !a.stale ? h("span", { class: "c2" }, ` Next: ${slotText(a.due_next)}.`) : null], link("Change…", "change-automation", () => this.startAutomate(t, auto)), off()),
      auto.note ? note("c2", "automation-note", `Note: ${auto.note}`) : null,
      auto.forced && clean < a.clean_needed ? note("c2", "armed-anyway", `Automated with fewer than ${a.clean_needed} clean runs (${clean} so far).`) : null,
      this.got!.paused
        ? note("warn", "automation-paused", "Paused. Missed times are skipped.")
        : a.stale
          ? note(
              "warn",
              false,
              `The recipe changed after you automated version ${auto.version}. It won't start until you review version ${t.version}. `,
              // Through the form, with its permissions, whatever the clean runs.
              link(`Review version ${t.version}…`, "confirm-version", () => this.startAutomate(t, auto)),
            )
          : null,
      a.poll_error ? note("warn", false, `Couldn't check your pull requests: ${a.poll_error}`) : null,
      ...missed.map((f) => note("c2", false, `${fireWhere(f)} ${MISSED[f.outcome]}${f.why ? `: ${f.why}` : ""}`)),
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
    const field = (label: string, id: string, value: string, placeholder: string, set: (v: string) => void, type = "text", hint = "") => formRow(label, id, box(id, value, placeholder, set, type), hint ? h("p", { class: "c3 small" }, hint) : null);
    const days = formRow(
      "Days",
      null,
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
    const note = h("textarea", { id: "plan-message", rows: "2", maxlength: String(NOTE_MAX), placeholder: "Optional. Added to the recipe for each run.", oninput: (e) => (plan.note = (e.target as HTMLTextAreaElement).value) }) as HTMLTextAreaElement;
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
        { class: "form" },
        formRow(
          "When",
          null,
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
          // Only the chosen option's fine print.
          h("p", { class: "c3 small", id: "plan-note" }, PLAN_ON.find(([on]) => on === plan.on)![2]),
        ),
        plan.on === "once" ? field("Date", "plan-date", plan.date, "", (v) => (plan.date = v), "date") : null,
        plan.on === "ci" ? null : field("Time", "plan-at", plan.at, "09:00", (v) => (plan.at = v), "time"),
        plan.on === "schedule" ? days : null,
        folder
          ? field("Folder", "plan-folder", plan.repo, "~/Documents/notes", (v) => (plan.repo = v), "text", "Pick a folder Claude Code already trusts, like the one your session ran in. Unattended, nobody can answer its trust prompt.")
          : field("Repository", "plan-repo", plan.repo, "~/code/project", (v) => (plan.repo = v)),
        folder || plan.on === "ci" ? null : field("Starting branch", "plan-base", plan.base, "main", (v) => (plan.base = v)),
        ...(t.inputs ?? []).map((input) => inputRow(input, `plan-input-${input.name}`, plan.inputs)),
        formRow("Note", "plan-message", note),
      ),
      h("section", {}, h("h2", {}, "Permissions when unattended"), permissionsTable(t, this.got!.allowed, this.got!.mode, true)),
      this.footer(
        anyway ? h("span", { class: "note warn", id: "anyway-warning" }, `${clean} of ${needed} recommended clean runs so far. A clean run is ${folder ? "" : "published or "}marked done without corrections.`) : null,
        h("button", { class: "btn primary", type: "button", id: "save-automation", onclick: save }, plan.on === "once" ? "Schedule run" : plan.on === "schedule" ? "Save schedule" : "Turn on"),
      ),
    ];
  }

  /** A form's last row: what to know before the button, Cancel, the button. */
  private footer(note: HTMLElement | null, primary: HTMLElement | null): HTMLElement {
    return h(
      "div",
      { class: "pfoot" },
      this.error ? h("p", { class: "note bad", role: "alert" }, sentence(this.error, this.name)) : null,
      note ?? h("span", { class: "grow" }),
      h("button", { class: "btn", type: "button", onclick: () => this.leave() }, "Cancel"),
      primary,
    );
  }

  /** Starts a suggested change from the corrections in `session`. */
  private teach(session: string): void {
    void this.act(async () => void (await this.daemon.call("teach.start", { name: this.name, session })));
  }

  /** The picker shows every session, not just the newest few. */
  private pickAll = false;
  /** The sessions with turns, to pick the one with the corrections. */
  private pickerView(): HTMLElement {
    const all = this.actions.sessions().filter((s) => s.turns > 0);
    const sessions = this.pickAll ? all : all.slice(0, PICKER_SHOWN);
    return h(
      "section",
      { id: "teach-picker" },
      sessions.length
        ? h(
            "ul",
            { class: "plain rows" },
            ...sessions.map((s) =>
              h(
                "li",
                {},
                h("button", { class: "link", type: "button", "data-teach-session": s.id, onclick: () => this.teach(s.id) }, s.title ?? "Untitled session"),
                h("span", { class: "c2" }, s.cwd?.split("/").filter(Boolean).pop() ?? ""),
                h("span", { class: "c3" }, s.turns === 1 ? "1 turn" : `${s.turns} turns`),
              ),
            ),
          )
        : h("p", { class: "flat c2" }, "No sessions yet."),
      all.length > sessions.length
        ? h("p", { class: "flat" }, h("button", { class: "link", type: "button", id: "teach-show-all", onclick: () => ((this.pickAll = true), this.render()) }, `Show all ${all.length}`))
        : null,
      this.footer(null, null),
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
          ? [h("p", { class: "flat c2" }, "Reading your corrections…")]
          : g.stage === "failed"
            ? [
                h("p", { class: "flat bad" }, sentence(g.error, t.name)),
                h(
                  "div",
                  { class: "range" },
                  h(
                    "button",
                    {
                      class: "btn",
                      type: "button",
                      "data-teach-again": g.id,
                      onclick: () =>
                        void this.act(async () => {
                          await this.daemon.call("teach.dismiss", { name: t.name, id: g.id });
                          await this.daemon.call("teach.start", { name: t.name, session: g.session });
                        }),
                    },
                    "Try again",
                  ),
                  dismiss,
                ),
              ]
            : g.stage === "refused"
              ? [
                  h(
                    "p",
                    { class: "flat" },
                    `Not suggested, because it would ${g.loosens.map(loosening).join(", ")}. A suggestion can only tighten a recipe. To loosen it, use Edit.`,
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
                        `Made for version ${g.from_version}. The recipe has changed since, so it can't be applied. `,
                        h("button", { class: "link", type: "button", "data-teach-again": g.id, onclick: () => void this.teach(g.session) }, "Suggest again from the same session"),
                      )
                    : null,
                  ...g.changes.map((section) => h("div", {}, h("p", { class: "flat c2" }, capital(SECTION[section])), diffBlock(field(t, section), field(g.proposed, section)))),
                  h(
                    "div",
                    { class: "range" },
                    h(
                      "button",
                      {
                        class: "btn primary",
                        type: "button",
                        "data-apply": g.id,
                        disabled: g.stale,
                        onclick: () =>
                          void this.act(async () => {
                            const done = await this.daemon.call("teach.apply", { name: t.name, id: g.id });
                            if (done.export_error) this.warning = done.export_error;
                          }),
                      },
                      "Apply",
                    ),
                    dismiss,
                  ),
                ];
      return h(
        "section",
        { class: "suggestion", "data-suggestion": g.id },
        h("h2", {}, "Suggested change"),
        h("p", { class: "flat c2" }, where),
        ...body,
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
              ? `Hatched from turns ${source.from}–${source.to} of a session`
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
            : h("button", { class: "btn", type: "button", "data-rollback": String(v.version), onclick: () => ((this.rollbackTo = { to: v.version, seen: t.version }), this.render()) }, "Roll back");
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
          { class: "confirm-row", role: "alertdialog", "aria-label": `Roll back to version ${target.version}` },
          h(
            "span",
            {},
            `Roll back to version ${target.version}? This changes ${sectionsInProse(target.restores ?? [])} and saves version ${t.version + 1}. Version ${t.version} stays in History.`,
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
              `Roll back to version ${target.version}`,
            ),
            h("button", { class: "btn", type: "button", onclick: () => ((this.rollbackTo = null), this.render()) }, "Cancel"),
          ),
        )
      : null;
    const saved = this.got!.history.find((v) => v.version === t.version)?.saved_ms;
    return this.fold(
      "history",
      "History",
      `Version ${t.version}${saved ? `, saved ${ago(saved)}` : ""}`,
      confirm,
      h(
        "div",
        { class: "tbl" },
        h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "Version"), h("th", {}, "Saved"), h("th", {}, "Change"), h("th", {}))), h("tbody", {}, ...rows)),
      ),
    );
  }

  /** Its latest runs, the rest one click away. Nothing before the first. */
  private runsSection(t: Taskling): HTMLElement | null {
    const all = this.got!.runs;
    if (!all.length) return null;
    const runs = this.allRuns ? all : all.slice(0, RUNS_FIRST);
    const duration = (from: number, to: number | null) => {
      if (to === null) return "—";
      const minutes = Math.floor((to - from) / 60000);
      if (minutes < 1) return "<1m";
      return minutes < 60 ? `${minutes}m` : `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
    };
    const mark = (text: string | false | undefined) => (text ? h("span", { class: "mark" }, text) : null);
    // Why it wasn't clean, unless its result says that already.
    const why = (r: (typeof all)[number]) => r.unclean?.filter((u) => u !== "not_published" && u !== "stopped").map((u) => UNCLEAN[u])[0];
    // Only runs Claude Code counted have a cost.
    const costs = runs.some((r) => r.cost_usd !== undefined);
    return h(
      "section",
      { id: "runs" },
      h(
        "h2",
        {},
        "Runs",
        all.length > runs.length ? h("button", { class: "link", type: "button", id: "runs-all", onclick: () => ((this.allRuns = true), this.render()) }, `Show all ${all.length}`) : null,
      ),
      h(
        "div",
        { class: "tbl" },
        h(
          "table",
          {},
          h("thead", {}, h("tr", {}, h("th", {}, "Started"), h("th", {}, "Result"), h("th", {}, "Output"), h("th", { class: "num" }, "Time"), costs ? h("th", { class: "num" }, "API cost") : null, h("th", {}))),
          h(
            "tbody",
            {},
            ...runs.map((r) =>
              h(
                "tr",
                {},
                h("td", { class: "c2" }, ago(r.started_ms), mark(r.started_by !== "manual" && STARTED[r.started_by]), mark(r.version !== t.version && `v${r.version}`)),
                h("td", { class: r.result === "failed" ? "bad" : "" }, resultText(r.result, t.place), mark(why(r))),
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
                costs ? h("td", { class: "mono num" }, r.cost_usd === undefined ? "—" : dollars(r.cost_usd)) : null,
                h(
                  "td",
                  { class: "act" },
                  r.started_by === "replay" && r.result !== "running" && r.result !== "failed"
                    ? h("button", { class: "link", type: "button", "data-compare": r.id, onclick: () => this.compare(r.id) }, "Compare")
                    : null,
                  // A finished run you corrected: what you changed can become the recipe's.
                  r.session && r.unclean?.some((u) => CORRECTED.includes(u))
                    ? h("button", { class: "link", type: "button", "data-teach": r.id, onclick: () => this.teach(r.session!) }, "Suggest a change")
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
    const field = (label: string, id: string, value: string, placeholder: string, set: (v: string) => void) => formRow(label, id, box(id, value, placeholder, set));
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
    const note = h("textarea", { id: "run-note", rows: "2", maxlength: String(NOTE_MAX), placeholder: "Optional. Added to the recipe for this run.", oninput: (e) => (form.note = (e.target as HTMLTextAreaElement).value) }) as HTMLTextAreaElement;
    note.value = form.note;
    return [
      h(
        "p",
        { class: "flat c2 say" },
        folder
          ? `Writes to a new folder inside the one below, like ${t.name}-${stamp(new Date())}. Changing files elsewhere asks first. Claude Code asks once whether you trust the folder.`
          : form.replay
            ? "Works in its own worktree and publishes nothing. Afterwards you can compare what it changed with what your session did."
            : `Works in its own worktree and branch. ${t.publish === "branch" ? "It pushes to the starting branch" : "It opens a draft pull request"} only after you approve.`,
      ),
      t.tools.browser?.sites.length
        ? h("p", { class: "flat c2 say", id: "run-browser" }, `Needs Chrome open with Claude in Chrome connected, for ${t.tools.browser.sites.join(", ")}. It may stop to ask you.`)
        : null,
      h(
        "div",
        { class: "form" },
        folder || !this.got?.source ? null : this.startFrom(t.name),
        folder
          ? field("Folder", "run-folder", form.repo, "~/Documents/notes", (v) => (form.repo = v))
          : form.replay
            ? null
            : field("Repository", "run-repo", form.repo, "~/code/project", (v) => (form.repo = v)),
        folder || form.replay ? null : field("Starting branch", "run-base", form.base, "The one checked out there", (v) => (form.base = v)),
        ...(t.inputs ?? []).map((input) => inputRow(input, `run-input-${input.name}`, form.inputs)),
        form.replay ? null : formRow("Note", "run-note", note),
      ),
      this.footer(
        null,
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
    return formRow(
      "Start from",
      null,
      h("div", { class: "opts", role: "radiogroup", "aria-label": "Start from" }, option(false, "from-branch", "A branch"), option(true, "from-session", "The commit your session started from (replay)")),
      !form.replay
        ? null
        : !o
          ? h("p", { class: "c3 small" }, "Finding the commit…")
          : "problem" in o
            ? h("p", { class: "note bad", role: "alert" }, `Can't replay: ${o.problem}.`)
            : h(
                "p",
                { class: "c2 small", id: "origin" },
                h("code", {}, o.start.slice(0, 7)),
                ` “${o.subject}” in ${o.repo}, ${ago(o.started_ms)}. Uncommitted changes from then aren't included.`,
                o.committed ? null : " Your session committed nothing, so only the replay's changes will show.",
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
    const back = h("div", { class: "pfoot" }, h("span", { class: "grow" }), h("button", { class: "btn", type: "button", id: "compare-close", onclick: () => this.leave() }, "Close"));
    if (!got) return [h("p", { class: "flat c3" }, "Comparing…"), back];
    const theirs = got.session?.files ?? [];
    const files = [...new Set([...theirs, ...got.replay.files])].sort();
    const mark = (there: boolean) => h("td", { class: there ? "" : "c3" }, there ? "Changed" : "—");
    const same = got.session !== null && got.patch === "";
    return [
      h(
        "section",
        { id: "compare" },
        h("p", { class: "flat c2" }, "Both start from ", h("code", {}, got.start.slice(0, 7)), ` “${got.subject}”.`),
        got.replay.uncommitted ? h("p", { class: "note" }, "Uncommitted changes in the replay aren't included.") : null,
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
          ? h("p", { class: "flat ok", id: "compare-same" }, "Both ended with the same files.")
          : null
        : got.patch === ""
          ? null
          : h(
              "section",
              {},
              h("h2", {}, got.session ? "Differences" : "Replay changes"),
              got.session ? h("p", { class: "flat c2" }, "− only in your session, + only in the replay") : null,
              h("pre", { class: "diff" }, ...patchLines(got.patch), got.truncated ? "\n… (cut short)" : ""),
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
    // Only steps are numbered: the order of the rest means nothing.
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
            { class: `rstep edit${label === "step" ? "" : " bare"}` },
            label === "step" ? h("span", { class: "n" }, String(i + 1)) : null,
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
      h("div", { class: "fld" }, h("h2", {}, "Steps"), list(this.draft.steps, "step", true)),
      h("div", { class: "fld" }, h("h2", {}, "Rules"), list(this.draft.rules, "rule", true)),
      h("div", { class: "fld" }, h("h2", {}, "Done when"), done),
      h(
        "div",
        { class: "form" },
        formRow("Model", "edit-model", model),
        t.place === "folder"
          ? null
          : formRow(
              "Publishes",
              null,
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
      ),
      t.tools.connectors?.length
        ? h(
            "div",
            { class: "fld", id: "edit-connectors" },
            h("h2", {}, "Connectors"),
            h("p", {}, "Runs read these without asking."),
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
        h("h2", {}, "Browser"),
        h("p", {}, "Runs open these sites in your Chrome, signed in as you, without asking. Other sites ask. With no sites, runs get no browser."),
        list(this.draft.sites, "site"),
        this.draft.sites.length ? browserChoice(this.draft.actions, (value) => (this.draft.actions = value)) : null,
      ),
      this.footer(h("span", { class: "note" }, `Saves as version ${t.version + 1}.`), h("button", { class: "btn primary", type: "button", id: "save", onclick: () => void save() }, "Save")),
    ];
  }

  private lookView(t: Taskling): Child[] {
    const look = this.look ?? this.lookOf(t);
    return [
      h(
        "div",
        { class: "look" },
        h("div", { class: "stage" }, svg(drawn(look))),
        h("div", { class: "picks" }, ...lookPicks(look, (next) => ((this.look = next), this.render()))),
      ),
      this.footer(null, h("button", { class: "btn primary", type: "button", id: "save-look", onclick: () => void this.act(async () => void (await this.daemon.call("taskling.look", { name: t.name, look }))) }, "Save")),
    ];
  }

  private startShare(t: Taskling): void {
    const from = this.got!.source && t.place !== "folder" ? this.actions.folderOf(this.got!.source.session) : null;
    this.share = { repo: this.share.repo || this.got!.added_from || from || "", preview: null };
    this.wrote = null;
    this.error = null;
    this.mode = "share";
    this.render();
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
        placeholder: "~/code/project",
        spellcheck: "false",
        // Another place: what's shown below no longer says what would be written.
        oninput: (e) => {
          this.share.repo = (e.target as HTMLInputElement).value;
          this.share.preview = null;
          this.error = null;
          this.root.querySelector(".pfoot .note.bad")?.remove();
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
        h("p", {}, "Writes the recipe into a repository for you to commit. Its schedule, runs and source session aren't included."),
        h("div", { class: "newterm wide" }, input, h("button", { class: "btn", type: "button", id: "share-look", onclick: () => void look() }, "Preview")),
      ),
      preview
        ? h(
            "div",
            { class: "fld", id: "share-preview" },
            h("p", { class: "mono c3 fpath" }, preview.path),
            preview.ignored ? h("p", { class: "flat warn", id: "share-ignored" }, "Git ignores this file here, so committing won't include it. Add it with ", h("span", { class: "mono" }, "git add -f"), ", or change the ignore rule.") : null,
            preview.personal.length ? h("p", { class: "flat warn", id: "share-personal" }, "Contains paths in your home folder, which others will see and won't have: ", h("span", { class: "mono" }, preview.personal.map((l) => l.trim()).join(" "))) : null,
            preview.same ? h("p", { class: "flat c2" }, "Already up to date.") : preview.replaces !== null ? h("p", { class: "flat c2" }, "Replaces the file that's there:") : null,
            preview.replaces !== null ? diffBlock(preview.replaces.trimEnd().split("\n"), preview.text.trimEnd().split("\n")) : h("pre", { class: "code" }, preview.text),
          )
        : null,
      this.footer(null, h("button", { class: "btn primary", type: "button", id: "share-write", disabled: !preview || preview.same, onclick: () => this.share.preview && write(this.share.preview) }, "Write file")),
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
        h("p", {}, REMOVES),
        h(
          "div",
          { class: "range" },
          h("button", { class: "btn", type: "button", onclick: () => this.leave() }, "Cancel"),
          h("button", { class: "btn danger", type: "button", id: "confirm-remove", onclick: remove }, "Remove"),
        ),
      ),
    ];
  }
}
