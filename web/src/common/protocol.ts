// The daemon protocol's TypeScript twin of crates/tasklings/src/daemon/protocol.rs.
// Every message has a sample in fixtures/protocol/, checked by tests/protocol.spec.ts.
// A protocol change updates the Rust type, this file and the fixture together (rule 15).
// This module never touches the DOM.

import type { Look } from "./mascot.js";

export const PROTOCOL = 1;

/** How a run publishes approved work: a pull request from its own branch,
 * or straight onto the branch it started from. */
export type Publish = "pr" | "branch";

/** Where a run works: a worktree of a repository, or a folder with no git. */
export type Place = "repo" | "folder";

/** Error codes clients branch on. */
export const ERRORS = {
  /** The call would discard work; the same call with `force` does it. */
  needsForce: -32004,
} as const;

export interface RpcError {
  code: number;
  message: string;
}

export interface HelloResult {
  protocol: number;
  build: string;
  /** Where the daemon's binary is installed; null if unknown. */
  exe: string | null;
  pid: number;
}

export interface StatusResult extends HelloResult {
  started_ms: number;
  clients: number;
  /** The tools Tasklings depends on, checked once at start; null until then. */
  tools: Tool[] | null;
  /** A problem in the user's Claude Code settings that stops runs; null when none. */
  claude_settings: { path: string; problem: string } | null;
}

/** One tool, as `tasklings doctor` reports it. */
export interface Tool {
  name: string;
  /** Its version line, or null when it's missing. */
  version: string | null;
  required: boolean;
  /** Why an optional tool matters. */
  why: string | null;
}

/** One terminal session in the sidebar. */
export interface SessionEntry {
  id: string;
  /** The terminal this Claude session ran in (a /clear starts a new id in the same terminal). */
  term: string;
  live: boolean;
  cwd: string | null;
  started_ms: number | null;
  turns: number;
  /** Turns the agent finished. */
  replies: number;
  title: string | null;
  /** A tool waiting at a permission prompt nobody has answered yet. */
  waiting: string | null;
  /** Whether the Hatch button is full: a quick, model-free guess. */
  looks_repeatable: boolean;
  /** Brought in from Claude Code's own transcript: Tasklings didn't watch it. */
  imported: boolean;
}

export type Outcome = "ok" | "failed" | "interrupted" | "denied" | "declined" | "no_result";

export interface Action {
  tool: string;
  /** The call in one line, e.g. a command or a relative path. */
  what: string;
  outcome: Outcome;
  error: string | null;
}

export interface Turn {
  number: number;
  prompt: string | null;
  reply: string | null;
  finished: boolean;
  actions: Action[];
}

/** One session in full: what hatch step 1 shows. */
export interface SessionDetail {
  id: string | null;
  term: string | null;
  cwd: string | null;
  started_ms: number | null;
  waiting: string | null;
  looks_repeatable: boolean;
  /** Brought in from Claude Code's or Codex's own history (whether the user was asked before a tool ran isn't known): which, the version that wrote it, and its records that couldn't be used. */
  imported: { from: "claude-code" | "codex"; version: string; skipped: number } | null;
  turns: Turn[];
}

/** A Claude Code or Codex session Tasklings didn't host: Claude Code's from file metadata only, Codex's from its own listing. */
export interface Importable {
  id: string;
  from: "claude" | "codex";
  /** The folder it ran in, `~/…` under the home: a Claude Code transcript's own `cwd`, else its project folder name (the path with / as -); Codex's folder. */
  folder: string;
  modified_ms: number;
  /** A Claude Code transcript's size; null for Codex. */
  bytes: number | null;
  /** Being read now. */
  importing: boolean;
  /** Why the last try to bring it in failed. */
  error: string | null;
}

export interface SessionList {
  sessions: SessionEntry[];
}

/** A recipe draft, as the distiller returns it and step 2 edits it. */
export interface Draft {
  name: string;
  description: string;
  done_when: string;
  steps: { text: string; turns: number[] }[];
  /** `from` is left out when there's no source for the value. */
  inputs: { name: string; default: string; from?: string }[];
  rules: { text: string; turn: number | null }[];
  checkpoints: { before: string[]; show: "diff" | "summary" }[];
  /** How the user published in the session; null if they didn't. */
  publish: Publish | null;
  never: { commands: string[]; paths: string[] };
  left_out: { turns: number[]; why: string }[];
  assumed: string[];
}

export type Topic = "gates" | "generalize" | "rules" | "done";

export interface Questions {
  questions: {
    topic: Topic;
    text: string;
    options: { label: string; detail: string }[];
    /** 1-based; always null for check-in ("gates") questions. */
    recommended: number | null;
  }[];
  not_asked: string[];
}

/** One answer per question: an option number (1-based) or the user's own words. */
export type Answer = { option: number } | { other: string };

export interface Answers {
  answers: Answer[];
  never: string | null;
}

export type Stage = "drafting" | "review" | "interview" | "finalizing" | "naming" | "installed";

/** A hatch attempt, as `hatch.get` and the `hatch` notification carry it. */
export interface Hatch {
  id: string;
  session: string;
  from: number;
  to: number;
  describe: string;
  /** Where its runs will work: decided from where the session ran. */
  place: Place;
  /** The sites the selected turns went to in the user's Chrome, whether
   * they used the browser at all, and whether they clicked, typed or ran a
   * script there. */
  browser: { sites: string[]; used: boolean; acted: boolean };
  /** The connector tools they read with, which its runs get, and the others they used, which its runs ask about. */
  connectors: { reads: string[]; acts: string[] };
  stage: Stage;
  /** The pass running now, if any. */
  running: 1 | 2 | 3 | null;
  error: { pass: number; message: string } | null;
  /** What its passes have cost, in dollars at API prices; null when Claude Code hasn't said. */
  cost_usd: number | null;
  draft: Draft | null;
  questions: Questions | null;
  /** The saved interview, once answered. */
  answers: Answers | null;
  final: Draft | null;
  /** What pass 3 changed against the recipe the user reviewed. */
  changes: Change[] | null;
  /** With the final recipe: `gh` commands a run of it couldn't do (runs may only read with `gh`). */
  gh_writes: string[] | null;
  /** With the final recipe: the rules a run of it pre-approves (it does these without asking). */
  allowed: string[] | null;
  /** With the final recipe: the Claude Code permission mode its runs would start in (from the user's settings, or how the latest run started); null until that's known. */
  mode: string | null;
  installed: Installed | null;
}

export type Change =
  | { kind: "step_added" | "step_removed" | "rule_added" | "rule_removed"; text: string }
  | { kind: "checkpoint_added" | "checkpoint_removed"; before: string[] }
  | { kind: "input_added"; name: string; default: string }
  | { kind: "input_removed"; name: string }
  | { kind: "input_default_changed"; name: string; from: string; to: string }
  | { kind: "never_command_added" | "never_command_removed" | "never_path_added" | "never_path_removed"; pattern: string }
  | { kind: "steps_reordered"; before: string[]; after: string[] }
  | { kind: "checkpoint_show_changed"; before: string[]; from: "diff" | "summary"; to: "diff" | "summary" }
  | { kind: "done_when_changed"; from: string; to: string }
  | { kind: "step_changed"; from: string; to: string }
  | { kind: "publish_changed"; from: Publish | null; to: Publish | null };

export interface Installed {
  name: string;
  spec: string;
  files: string[];
  dropped_tools: string[];
}

/** An installed taskling's spec (taskling.toml as JSON). Empty lists are left out. */
export interface Taskling {
  format: number;
  name: string;
  version: number;
  engine: "claude" | "codex" | "either";
  /** The model its runs use, as `claude --model` takes it; absent means the user's default. */
  model?: string;
  description: string;
  done_when: string;
  steps: string[];
  assumed?: string[];
  trigger: { kind: "manual" | "schedule" | "event" };
  inputs?: { name: string; default: string; from?: string }[];
  rules?: { text: string; learned_from?: { turn: number } }[];
  never: { commands: string[]; paths: string[] };
  checkpoints?: { before: string[]; show: "diff" | "summary" }[];
  /** Absent means "pr". */
  publish?: Publish;
  /** Absent means "repo". */
  place?: Place;
  /** `connectors`: tools of the user's claude.ai connectors its runs may read with; absent means none. */
  tools: { allow: string[]; browser?: Browser; connectors?: string[] };
  look?: Look;
}

/** A recipe's use of the user's Chrome: absent when its session didn't use it. */
export interface Browser {
  /** Its pages may be on these (and under them); going elsewhere asks. */
  sites: string[];
  /** Clicks, typing and scripts: asked about each time, or allowed. */
  actions: "ask" | "allow";
}

/** A library row: a taskling, or one whose spec doesn't load and why. */
export type TasklingRow =
  | {
      name: string;
      description: string;
      version: number;
      engine: Taskling["engine"];
      trigger: Taskling["trigger"]["kind"];
      place: Place;
      look: Look | null;
      /** New runs are refused. */
      paused: boolean;
      /** Why an automated start needs the user to fix something, until they open its page; null when nothing does. */
      needs_you: string | null;
      stats: RunStats;
    }
  | { name: string; problem: string };

/** How a run went: only what was recorded. */
/** `done`: the user said it did its job, with nothing to publish (`run.done`). */
export type RunResult = "running" | "published" | "failed" | "done" | "stopped" | "ended";

/** How a run started; clients may only start `manual`, `test` or `replay` runs. */
export type StartedBy = "manual" | "test" | "replay" | "schedule" | "event";

/** Why a finished run wasn't clean. */
/** `refused`: something it tried was refused in a run nobody was watching (a step it skipped). */
export type Unclean = "not_published" | "stopped" | "sent_back" | "typed" | "interrupted" | "declined" | "redirect" | "refused";

/** Where a run's work went. */
export interface Publication {
  ms: number;
  to: string;
  url?: string;
}

/** One run of a taskling, kept after the run is removed. */
export interface RunRecord {
  v: 1;
  id: string;
  version: number;
  started_ms: number;
  ended_ms: number | null;
  result: RunResult;
  branch: string;
  published?: Publication;
  started_by: StartedBy;
  /** Its terminal's session (Teach reads its corrections there). */
  session?: string;
  /** Commits it pushed (a CI failure on one never starts another run). */
  pushed?: string[];
  /** Which rules judged `clean`: an older verdict counts as unknown. */
  judged?: number;
  /** Once finished: whether it was clean; absent on old records (unknown). */
  clean?: boolean;
  unclean?: Unclean[];
  /** A folder run's own folder: where what it wrote stays. */
  output?: string;
  /** See `Run.cost_usd`. */
  cost_usd?: number;
}

/** A taskling's runs over the last `days` days, and its latest run. */
export interface RunStats {
  days: number;
  total: number;
  published: number;
  /** Marked done: how a folder taskling's runs finish. */
  done: number;
  /** Clean runs, all time (automation asks for three). */
  clean: number;
  last: RunRecord | null;
}

/** A part of a recipe, to say which parts two versions differ in. */
export type Section =
  | "description"
  | "steps"
  | "done_when"
  | "inputs"
  | "rules"
  | "checkpoints"
  | "never"
  | "publish"
  | "tools"
  | "assumed"
  | "trigger"
  | "engine"
  | "model";

/** One version of a taskling, newest first. */
export interface VersionRow {
  version: number;
  /** When it was saved; null when that isn't known. */
  saved_ms: number | null;
  /** What it changed from the version before; null for the first, or when unknown. */
  changes: Section[] | null;
  /** Whether its file still loads. */
  loads: boolean;
  /** What restoring it would change in the current recipe; null for the current one. */
  restores: Section[] | null;
}

/** A file the taskling exports, and whether the copy on disk matches. */
export interface ExportFile {
  root: "claude" | "agents";
  path: string;
  text: string;
  on_disk: "same" | "differs" | "missing" | "unreadable";
  /** Why it couldn't be read, when unreadable. */
  problem: string | null;
}

/** A way a suggestion would let a run do more (refused: Teach only tightens). */
export type Loosening =
  | { kind: "never_command_removed" | "never_path_removed"; pattern: string }
  | { kind: "checkpoint_weakened"; before: string[] }
  | { kind: "tool_allowed"; rule: string }
  | { kind: "browser_site_added"; site: string }
  | { kind: "connector_added"; tool: string }
  | { kind: "browser_actions_allowed" | "publish_changed" | "engine_changed" | "trigger_changed" };

/** A suggested change from the user's corrections (Teach). */
export type Suggestion = {
  id: string;
  /** The session its corrections came from. */
  session: string;
  /** The version it was made from; it applies only to that one. */
  from_version: number;
  started_ms: number;
} & (
  | { stage: "running" }
  | { stage: "ready"; proposed: Taskling; changes: Section[]; /** Made from another recipe than the current one: it can't apply. */ stale: boolean }
  | { stage: "refused"; loosens: Loosening[] }
  | { stage: "unchanged" }
  | { stage: "failed"; error: string }
);

export type Weekday = "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun";

/** A local calendar day (days since 1970-01-01) and minute of it. */
export interface Slot {
  day: number;
  minute: number;
}

/** When a taskling runs on its own: on a schedule, or when a required
 * check fails on one of the user's pull requests. */
/** `once`: one run at a local date (`YYYY-MM-DD`) and time, after it was armed. */
export type When = { once: { date: string; at: string } } | { schedule: { at: string; days: Weekday[] } } | { ci_failed: Record<string, never> };

/** When a taskling runs on its own, where, and the recipe version the user agreed to. */
export interface Automation {
  version: number;
  /** A repository taskling's repository (absent for a folder taskling). */
  repo?: string;
  /** A folder taskling's folder (absent for a repository taskling). */
  folder?: string;
  /** The branch a scheduled run starts from (a CI run starts from the pull request's). */
  base: string;
  inputs?: Record<string, string>;
  when: When;
  /** Added to each run's prompt: why it runs, or what to do differently. */
  note?: string;
  /** When it was armed (set by the daemon). */
  armed: Slot;
  /** The user armed it anyway, before it had `clean_needed` clean runs. */
  forced?: boolean;
}

/** One line of the fire ledger: a slot or an event, and what came of it. */
export interface Fire {
  v: 1;
  ts_ms: number;
  slot?: Slot;
  /** `owner/repo@<commit>`: one start per commit. */
  event?: string;
  /** The pull request the event came from. */
  pr?: number;
  outcome: "armed" | "claimed" | "started" | "skipped" | "failed" | "seen";
  run?: string;
  why?: string;
  /** A skip or failure the user has to fix before it can start again (not a routine wait). */
  needs_you?: boolean;
}

export interface AutomationStatus {
  /** Clean runs needed before it may run on its own. */
  clean_needed: number;
  automation: Automation | null;
  /** The recipe changed since the user agreed: it waits for them. */
  stale: boolean;
  due_next: Slot | null;
  /** Why the last look at pull requests failed (gh signed out, say). */
  poll_error: string | null;
  /** Something about it can't be read; nothing starts until it's fixed or stopped. */
  error: string | null;
  /** The latest fires, newest first. */
  fires: Fire[];
}

export interface Settings {
  theme: "system" | "light" | "dark";
  /** Off: a coloured dot stands in for each mascot. */
  mascots: boolean;
}

export interface TasklingList {
  tasklings: TasklingRow[];
}

/** Method name to its params and result. */
/** A recipe in a repository's `.tasklings/`. `new`: not in the library; `update`: it changed there since; `ahead`: only the library's copy did; `taken`: the library has something else by that name. */
export type SharedRow = { repo: string; name: string; description: string; look: Look | null; standing: "new" | "same" | "update" | "ahead" | "taken" } | { repo: string; name: string; problem: string };

export interface Methods {
  /** `events: true` asks for pushed notifications; the CLI leaves it out. */
  hello: { params: { protocol: number; token: string; events?: boolean }; result: HelloResult };
  "daemon.status": { params: Record<string, never>; result: StatusResult };
  /** Checks the tools again; `daemon.status` has the result once done. */
  "daemon.check": { params: Record<string, never>; result: { checking: true } };
  "session.list": { params: Record<string, never>; result: SessionList };
  "session.open": { params: { cwd: string; args?: string[] }; result: { id: string } };
  "session.close": { params: { id: string }; result: { closed: boolean } };
  /** Takes an ended session off the list (Tasklings' own trace of it; Claude Code's transcript stays). Refused while its terminal is open, for a run's terminal, or while a hatch of it is unfinished. */
  "session.remove": { params: { id: string }; result: { removed: boolean } };
  /** `codex`: whether Codex's sessions are being listed (it starts Codex, so on page connect and `daemon.check` only), or why they couldn't be. */
  "session.importable": { params: Record<string, never>; result: { sessions: Importable[]; codex: { listing: boolean; error: string | null } } };
  /** Starts bringing in one Claude Code or Codex session by ID (a Codex one only if the last listing has it); it appears in `session.list` when read, or its importable row says why not. */
  "session.import": { params: { id: string }; result: { id: string } };
  "session.turns": { params: { id: string }; result: SessionDetail };
  "hatch.start": {
    params: { session: string; from?: number; to?: number; describe?: string };
    result: { id: string };
  };
  "hatch.get": { params: { id: string }; result: Hatch };
  "hatch.list": {
    params: Record<string, never>;
    /** Newest first; `from`–`to` and `describe` tell several attempts on one session apart. */
    result: { hatches: { id: string; session: string; from: number; to: number; describe: string | null; stage: Stage; running: number | null }[] };
  };
  "hatch.edit": { params: { id: string; draft: Draft }; result: Hatch };
  "hatch.questions": { params: { id: string }; result: Hatch };
  /** Back to the recipe or the questions; going on runs the later passes again. */
  "hatch.back": { params: { id: string; to: "review" | "interview" }; result: Hatch };
  "hatch.answer": { params: { id: string; answers: Answers }; result: Hatch };
  "hatch.install": { params: { id: string; name: string; look?: Look; browser_actions?: "ask" | "allow" }; result: Installed };
  "hatch.discard": { params: { id: string }; result: { discarded: boolean } };
  "taskling.list": { params: Record<string, never>; result: TasklingList };
  "taskling.get": {
    params: { name: string };
    result: {
      taskling: Taskling;
      /** Names this exact recipe: `automation.set` sends it back, so the user agrees to what they saw. */
      digest: string;
      /** `gh` commands its steps use that a run can't (runs may only read with `gh`): it would stop there. */
      gh_writes: string[];
      /** The rules a run pre-approves: what it does without asking. */
      allowed: string[];
      /** The Claude Code permission mode its runs start in (`default`, `acceptEdits`, `plan`, `auto`, `dontAsk`), from the user's settings or how the latest run started; null until that's known. */
      mode: string | null;
      source: { session: string; from: number; to: number; hatch: string } | null;
      /** The repository it was added from, if it wasn't hatched here. */
      added_from: string | null;
      history: VersionRow[];
      paused: boolean;
      stats: RunStats;
      /** The latest 50; `stats` counts them all. */
      runs: RunRecord[];
      exports: { files: ExportFile[]; dropped_tools: string[] };
      /** Suggested changes, newest first. */
      suggestions: Suggestion[];
      automation: AutomationStatus;
    };
  };
  /** Puts a taskling on a schedule or CI events (from 3 clean runs; `version` and `digest` are the recipe on screen). */
  /** `force`: arm it before it has `clean_needed` clean runs; the user's explicit choice, never carried over. */
  "automation.set": { params: { name: string; automation: Omit<Automation, "armed" | "base" | "forced"> & { base?: string; digest: string; force?: boolean } }; result: AutomationStatus };
  "automation.clear": { params: { name: string }; result: { cleared: boolean } };
  /** The user opened the taskling's page: what needed them is seen. */
  "automation.seen": { params: { name: string }; result: AutomationStatus };
  /** The recipes shared by repositories the user has worked in. */
  "share.list": { params: Record<string, never>; result: { shared: SharedRow[] } };
  /** One in full, to look over. `current` is the library's copy when this would update it; `edited`: with the user's own changes, which it would replace. */
  "share.get": {
    params: { repo: string; name: string };
    result: {
      repo: string;
      text: string;
      taskling: Taskling;
      allowed: string[];
      mode: string | null;
      gh_writes: string[];
      standing: "new" | "same" | "update" | "ahead" | "taken";
      current: { taskling: Taskling; edited: boolean } | null;
      changes: Section[];
    };
  };
  /** Adds it, or updates the library's copy: only if the file is still the `text` shown. */
  "share.add": { params: { repo: string; name: string; text: string }; result: { files: string[]; dropped_tools: string[]; version: number; export_error?: string } };
  /** What sharing would write; `replaces` is a different file there now; `ignored`: git leaves that file out there; `personal`: lines naming the user's home folder. */
  "share.preview": { params: { name: string; repo: string }; result: { repo: string; path: string; same: boolean; replaces: string | null; ignored: boolean; personal: string[]; text: string } };
  /** Writes the previewed `text` over the file seen (`replaces`). Nothing is committed. */
  "share.write": { params: { name: string; repo: string; text: string; replaces: string | null }; result: { path: string } };
  /** Starts a suggested change from the corrections in `session`. */
  "teach.start": { params: { name: string; session: string; from?: number; to?: number }; result: { id: string } };
  /** Applies a ready suggestion as a new version (from the version it was made from). */
  "teach.apply": { params: { name: string; id: string }; result: { files: string[]; dropped_tools: string[]; version: number; export_error?: string } };
  "teach.dismiss": { params: { name: string; id: string }; result: { dismissed: boolean } };
  "taskling.pause": { params: { name: string; paused: boolean }; result: { paused: boolean } };
  /** Restores version `to` as a new version; `version` is the one the user saw. */
  "taskling.rollback": {
    params: { name: string; to: number; version: number };
    result: { files: string[]; dropped_tools: string[]; version: number; export_error?: string };
  };
  "settings.get": { params: Record<string, never>; result: { settings: Settings } };
  /** Changes only the settings given. */
  "settings.set": { params: { settings: Partial<Settings> }; result: { settings: Settings } };
  "taskling.save": {
    params: { name: string; taskling: Taskling };
    /** `export_error`: saved, but the skill couldn't be regenerated. */
    result: { files: string[]; dropped_tools: string[]; version: number; export_error?: string };
  };
  "taskling.look": { params: { name: string; look: Look }; result: { look: Look } };
  "taskling.remove": { params: { name: string }; result: { removed: boolean } };
  "hatch.retry": { params: { id: string }; result: Hatch };
  "hatch.cancel": { params: { id: string }; result: Hatch };
  "run.start": {
    /** `version`: the version the user was looking at; refused if it changed.
     * `repo` (and `base`) for a repository taskling, `folder` for a folder one.
     * `note`: the user's words for this run, added to its prompt. */
    params: { taskling: string; repo?: string; folder?: string; base?: string; inputs?: Record<string, string>; note?: string; version?: number; started_by?: "manual" | "test" | "replay" };
    /** A repository run's branch and worktree, or a folder run's own folder. */
    result: { id: string; session: string; branch: string; worktree: string } | { id: string; session: string; output: string };
  };
  "run.list": { params: Record<string, never>; result: { runs: Run[] } };
  "run.get": { params: { id: string }; result: Run };
  /** A text file a folder run wrote, by its path in the run's own folder as `run.get` lists it (refused for a link, anything outside, over 256 KB, or not UTF-8). */
  "run.file": { params: { id: string; path: string }; result: { path: string; text: string } };
  "run.stop": { params: { id: string }; result: { stopped: boolean } };
  /** It did its job with nothing to publish: stops its terminal and counts toward the clean runs (refused unless its agent finished its turn, nothing waits, and it never asked to publish). */
  "run.done": { params: { id: string }; result: Run };
  /** Publish `oid`, which must be the commit the user was shown. */
  /** `from`: where the range the user was shown starts; refused if it changed. */
  "run.approve": { params: { id: string; oid: string; from: string; to: string }; result: Run };
  /** Turn down `oid`, which must be the commit the user was shown. */
  "run.reject": { params: { id: string; oid: string; reason?: string }; result: Run };
  /** Everything the push would send: `from..oid`, its commits, stat and (capped) patch. */
  /** `force` discards uncommitted work; `kept_branch` names a branch kept because its commits aren't on the remote. */
  /** `remote_branches`: branches the run published, which stay on the remote (deleting them is the user's call). */
  "run.remove": { params: { id: string; force?: boolean }; result: { removed: boolean; kept_branch: string | null; remote_branches: string[] } };
  /** What a replay would start from: the commit the hatched session started at. `committed`: the session built commits on it, to compare with. */
  "taskling.origin": { params: { name: string }; result: { repo: string; start: string; subject: string; started_ms: number; committed: boolean } };
  /** How a replay's result compares with its session's; `patch` goes from the session's to the replay's (from `start`, if the session committed nothing). */
  "run.compare": {
    params: { id: string };
    result: {
      start: string;
      subject: string;
      session: { oid: string; files: string[] } | null;
      /** `uncommitted`: its worktree holds more than it committed. */
      replay: { oid: string; files: string[]; uncommitted: boolean };
      patch: string;
      truncated: boolean;
    };
  };
  "run.diff": {
    params: { id: string };
    result: {
      oid: string;
      from: string;
      branch: string;
      remote: string | null;
      /** Approving opens a pull request: a `pr` run whose remote can host one. */
      pull_request: boolean;
      /** `before_run`: already on the starting branch when the run began (the user's own, not yet on the remote); the push takes it too. */
      commits: { oid: string; subject: string; before_run: boolean }[];
      /** All of them, when `commits` is cut short. */
      total_commits: number;
      stat: string;
      patch: string;
      truncated: boolean;
    };
  };
}

/** A run: a taskling working in its own worktree and branch. */
export interface Run {
  id: string;
  taskling: string;
  version: number;
  /** Its recipe's done-when when it started: asked about before marking it done. */
  done_when: string;
  repo: string;
  worktree: string;
  branch: string;
  /** The branch it started from, and that branch's commit then. */
  base: string;
  base_oid: string;
  /** How approved work is published, from the taskling at start. */
  publish: Publish;
  /** Where an approved commit is pushed, captured at start (no passwords). */
  remote: { name: string; push_url: string } | null;
  /** Commits this run has pushed to its branch. */
  pushed?: string[];
  /** Branches this run created on the remote. */
  remote_branches?: string[];
  /** Its Claude Code session, which is also its terminal. */
  session: string;
  started_ms: number;
  /** Where its agent is: being set up, never started (`start_error` says why), running, or ended. */
  status: "starting" | "failed" | "running" | "ended";
  start_error?: string;
  /** Its start job finished; without it (and not starting), the start was interrupted. */
  launched: boolean;
  /** The commit the agent last asked to publish, and where publishing is. */
  checkpoint?: RunCheckpoint;
  /** A rejection the agent hasn't heard yet. */
  rejected?: { oid: string; text: string };
  /** When the user stopped it, or Tasklings stopped a run nobody watched. */
  stopped_ms?: number;
  /** When the user said it did its job. */
  done_ms?: number;
  /** A run nobody watched that Tasklings closed: its agent finished (for a
   * repository run, without asking to publish), or it waited at a prompt
   * nobody could answer, or ran too long (an hour in a folder, three in a
   * repository). */
  closed?: { ms: number; why: "finished" | "waiting" | "too_long" };
  /** The user's note for this run, added to its prompt. */
  note?: string;
  /** Its taskling's look when it started: its row keeps it once the
   * taskling is removed. */
  look?: Look;
  /** Its first finished publication. */
  published?: Publication;
  /** What it cost, in dollars at API prices, as Claude Code counted it: once
   * it has ended, when that's known. */
  cost_usd?: number;
  started_by: StartedBy;
  /** Its send-backs are traced (older runs can't be judged clean). */
  traced?: boolean;
  last_published_ms?: number;
  /** A folder taskling's run: the folder it works in and its own folder there.
   * Its repository fields are then empty. */
  folder?: { folder: string; output: string };
  /** A replay: the commit its session started from, and the one it ended on. */
  replay?: { start: string; subject: string; session_commit?: string };
  /** A folder run, from `run.get` only: its agent's latest finished reply. */
  reply?: string | null;
  /** A folder run, from `run.get` only: files in its own folder, the
   * shallowest first (at most 50). */
  files?: string[];
  /** A folder run, from `run.get` only: there are more files than shown. */
  more_files?: boolean;
  /** From `run.get` only, once it has ended: what the user did to put it right, in order. */
  steers?: Steer[];
  /** When Teach last read its corrections. */
  taught_ms?: number;
  /** From `run.get` only: what couldn't be read of the above. */
  result_error?: string | null;
}

/** `text` is the user's own words (a prompt, why they sent work back), or the
 * tool they stopped or declined. */
export interface Steer {
  kind: "typed" | "sent_back" | "interrupted" | "declined";
  text: string | null;
}

export interface RunCheckpoint {
  branch: string;
  oid: string;
  /** Where the outgoing commits start. */
  from: string;
  /** The agent's own account of the work, shown with the diff. */
  summary: string;
  /** The name the work is published under, when the agent gave one. */
  publish_as?: string;
  /** Untracked files left out of the commit (a forgotten new file shows here). */
  untracked?: string[];
  /** In a run started on its own: what the guard refused (`call — why`), steps it skipped. */
  refused?: string[];
  asked_ms: number;
  approved_ms?: number;
  /** Push and pull request outcomes, saved separately. */
  push?: PublishOutcome;
  pr?: PublishOutcome;
  /** `interrupted`: approved, but publishing stopped before it finished. */
  state: "waiting" | "publishing" | "published" | "failed" | "interrupted";
}

/** One publishing step: `detail` is the pull request's URL, or why it failed. */
export interface PublishOutcome {
  ok: boolean;
  detail: string;
  /** A pull request that was opened (or found): its address, the only link. */
  url?: string;
}

/** Pushed by the daemon without being asked. */
export interface Notifications {
  sessions: SessionList;
  /** A snapshot, or just the ID of an attempt discarded (anywhere). */
  hatch: Hatch | { id: string; stage: "discarded" };
  tasklings: TasklingList;
  /** A snapshot, or just the ID of a run removed (anywhere). */
  run: Run | { id: string; status: "removed" };
}
