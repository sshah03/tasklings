// The app shell: a sidebar of terminals (and recent ended sessions, which
// can still be hatched); the selected session's bar with the Hatch button and
// its terminal; and the hatch takeover.

import { drawn, defaultLook, safeLook } from "../common/mascot.js";
import { ERRORS } from "../common/protocol.js";
import type { Hatch, Methods, Run, SessionEntry, Steer, TasklingRow } from "../common/protocol.js";
import { Daemon, DaemonError } from "../rpc.js";
import { h, patchLines } from "./elements.js";
import type { Child } from "./elements.js";
import { HatchFlow } from "./hatch.js";
import { mascot } from "./look.js";
import { Palette } from "./palette.js";
import type { Command } from "./palette.js";
import { prose } from "./prose.js";
import { SettingsSheet } from "./settings.js";
import { desktop, openLinksOutside, type Shell } from "./shell.js";
import { TasklingPage } from "./taskling.js";
import { Attached } from "./terminal.js";
import { Home } from "./home.js";

const sidebar = document.querySelector<HTMLElement>("#sessions")!;
const main = document.querySelector<HTMLElement>("main")!;

/** How long Home waits for an imported session before saying it's still being read. */
const IMPORT_WAIT_MS = 3 * 60 * 1000;

/** Ended sessions shown under "Recent": enough to find yesterday's work. */
const RECENT = 15;

/** The token arrives in the URL fragment (never sent to a server); keep it in memory only. */
function takeToken(): string | null {
  const match = /^#t=([0-9a-f]{64})$/.exec(location.hash);
  history.replaceState(null, "", location.pathname);
  return match?.[1] ?? null;
}

let daemon: Daemon;
let token = "";
let sessions: SessionEntry[] = [];
let library: TasklingRow[] = [];
let page: TasklingPage | null = null;
let shown = "";
let selected: string | null = null;
let attached: Attached | null = null;
let flow: HatchFlow | null = null;
let palette: Palette | null = null;
let settingsSheet: SettingsSheet | null = null;

/** What ⌘K offers: what's waiting, where to go, and what to do, all things
 * the app already does elsewhere. */
function commands(): Command[] {
  const list: Command[] = [];
  const decide = [...runs.values()].find((r) => DECIDING.includes(r.checkpoint?.state ?? ""));
  const prompt = sessions.find((s) => s.live && s.waiting !== null);
  if (decide) list.push({ label: `${decide.taskling} is waiting for your approval`, hint: "Waiting", run: () => select(decide.session) });
  else if (prompt) list.push({ label: `${rowName(prompt)} is waiting for you`, hint: "Waiting", run: () => select(prompt.id) });
  for (const t of needingYou()) list.push({ label: `${t.name} couldn't start on its own`, hint: "Waiting", run: () => showTaskling(t.name) });
  list.push({ label: "New terminal", hint: "Action", run: () => (goHome(), home?.focus()) });
  const entry = sessions.find((s) => s.id === selected);
  if (entry && !runOf(entry) && entry.turns > 0 && !flow) list.push({ label: "Hatch a Taskling from this session", hint: "Action", run: () => void openHatch(entry) });
  list.push({ label: "All tasklings", hint: "Go to", run: goHome });
  for (const s of sessions.filter((s) => s.live || s.turns > 0).slice(0, 30)) {
    const folder = s.cwd?.split("/").filter(Boolean).pop() ?? "";
    list.push({ label: rowName(s), hint: s.live ? `Terminal · ${folder}` : `Ended · ${folder}`, run: () => select(s.id) });
  }
  for (const t of library) {
    list.push({ label: t.name, hint: "Taskling", run: () => showTaskling(t.name) });
    if (!("problem" in t) && !t.paused) list.push({ label: `Run ${t.name}…`, hint: "Opens its Run form", run: () => (showTaskling(t.name), page?.startRun()) });
  }
  list.push({ label: "Settings", hint: "Action", run: () => void settingsSheet?.open() });
  return list;
}

/** Home, while no terminal or page is on screen. */
let home: Home | null = null;

function dropHome(): void {
  home?.dispose();
  home = null;
}

/** What Home lists: folders terminals ran in, newest first, and sessions
 * worth hatching (with turns, not a run's own terminal). */
function refreshHome(): void {
  if (!home) return;
  const folders = [...new Set(sessions.map((s) => s.cwd).filter((c): c is string => c !== null))].slice(0, 4);
  const candidates = sessions.filter((s) => s.turns > 0 && !runOf(s)).slice(0, 8);
  home.update(folders, library, candidates);
}

/** A sidebar row's name: a run's is its taskling's (its first prompt is
 * Tasklings' own instructions), a terminal's its first prompt. */
function rowName(entry: SessionEntry): string {
  const run = runOf(entry);
  return run ? run.taskling : (entry.title ?? "New session");
}

/** The next thing waiting for the user, after the one on screen. */
/** Tasklings whose automated start needs the user to fix something. */
function needingYou(): (TasklingRow & { needs_you: string })[] {
  return library.filter((t): t is TasklingRow & { needs_you: string } => !("problem" in t) && t.needs_you !== null);
}

/** The next thing waiting after the one shown: a terminal, or a taskling
 * whose automated start needs the user. */
function goToNextWaiting(): void {
  const waiting: { key: string; go: () => void }[] = [
    ...sessions.filter((s) => waitingFor(s) !== null).map((s) => ({ key: `s:${s.id}`, go: () => select(s.id) })),
    ...needingYou().map((t) => ({ key: `t:${t.name}`, go: () => showTaskling(t.name) })),
  ];
  const at = waiting.findIndex((w) => w.key === (page ? `t:${page.name}` : `s:${selected}`));
  waiting[(at + 1) % waiting.length]?.go();
}

/** Back to Home: nothing selected. */
function goHome(): void {
  if (flow) return;
  generation++;
  page?.dispose();
  page = null;
  selected = null;
  renderSidebar();
  renderSession();
}
/** Bumped on every navigation, so a view whose RPCs finish late doesn't paint. */
let generation = 0;
let opening = false;
type Attempt = Methods["hatch.list"]["result"]["hatches"][number];
/** Unfinished hatch attempts, newest first, by session: a long session can
 * hold several jobs, each hatched from its own turns. */
let unfinished = new Map<string, Attempt[]>();
/** Runs, by ID. A run's terminal is its session. */
let runs = new Map<string, Run>();
/** What would be published, fetched for the checkpoint card, by `cardKey`. */
const diffs = new Map<string, Methods["run.diff"]["result"]>();
/** Fetches under way, by `cardKey`, so a repaint doesn't start another. */
const fetching = new Set<string>();
/** Fetches that failed, by `diffKey`: retried only when the user asks. */
const diffFailed = new Set<string>();
/** Patches the user opened on a card (by commit): a card rebuilt by a live
 * update keeps them open. */
const openPatches = new Set<string>();

/** Identifies what a diff covers: the run and its whole reviewed range. */
function diffKey(run: Run): string {
  const c = run.checkpoint!;
  return `${run.id}:${c.from}..${c.oid}>${destination(run)}`;
}

/** Where a run's checkpoint would be published. */
function destination(run: Run): string {
  const c = run.checkpoint!;
  return run.publish === "branch" ? run.base : (c.publish_as ?? c.branch);
}
/** What `run.get` says of a run beyond its snapshot (a folder run's result,
 * and what the user corrected in one that ended), by run ID, with the
 * terminal's progress when it was read: read again when that changes (a
 * finished turn has a new reply, and maybe new files). */
const results = new Map<string, { at: string; reply: string | null; files: string[]; more: boolean; steers: Steer[]; error: string | null }>();
const readingResult = new Set<string>();

/** The file open on a folder run's card, by run ID: its text once read, or
 * why it couldn't be, and the terminal's progress when it was asked for
 * (a later turn may have changed it). */
const opened = new Map<string, { path: string; at: string; text: string | null; error: string | null }>();
/** The file the user chose there, which stays open from turn to turn. */
const picked = new Map<string, string>();

function openFile(run: Run, entry: SessionEntry, path: string, at: string): void {
  const before = opened.get(run.id);
  // What it said stays up while the same file is read again.
  const asked = { path, at, text: before?.path === path ? before.text : null, error: null };
  opened.set(run.id, asked);
  const show = (text: string | null, error: string | null) => {
    // Only if it's still the one asked for.
    if (opened.get(run.id) !== asked) return;
    opened.set(run.id, { path, at, text, error });
    if (selected === entry.id) renderSession();
  };
  void daemon
    .call("run.file", { id: run.id, path })
    .then((r) => show(r.text, null))
    .catch((error: Error) => show(null, error.message));
}

/** The file a finished run is about: the first its reply names, or else the
 * first listed, of those that read as text. */
function mainFile(reply: string, files: string[]): string | null {
  const text = files.filter((f) => /\.(md|markdown|txt|csv)$/i.test(f));
  const named = text
    .map((f) => ({ f, i: reply.indexOf(f.split("/").pop() ?? f) }))
    .filter((n) => n.i >= 0)
    .sort((x, y) => x.i - y.i);
  return named[0]?.f ?? text[0] ?? null;
}

/** What was read of a run, read again when its terminal has moved on; null
 * until the first read is back. */
function readResult(run: Run, entry: SessionEntry) {
  const at = `${entry.turns}:${entry.replies}:${entry.live}:${entry.waiting ?? ""}`;
  const got = results.get(run.id);
  if (got?.at !== at && !readingResult.has(run.id)) {
    readingResult.add(run.id);
    void daemon
      .call("run.get", { id: run.id })
      .then((r) => results.set(run.id, { at, reply: r.reply ?? null, files: r.files ?? [], more: r.more_files ?? false, steers: r.steers ?? [], error: r.result_error ?? null }))
      .catch((error: Error) => results.set(run.id, { at, reply: null, files: [], more: false, steers: [], error: error.message }))
      .finally(() => {
        readingResult.delete(run.id);
        if (selected === entry.id) renderSession();
      });
  }
  return got ?? null;
}

/** Corrections quoted on an ended run's screen, at most. */
const STEERS_SHOWN = 4;

/** What one correction was, for the person who made it. */
function steered(s: Steer): string {
  switch (s.kind) {
    case "typed":
      return s.text ? `“${s.text}”` : "You sent another prompt";
    case "sent_back":
      return s.text ? `Sent back: “${s.text}”` : "You sent its work back";
    case "interrupted":
      return `You stopped ${s.text}`;
    case "declined":
      return `You declined ${s.text}`;
  }
}

/** On a run that ended after the user corrected it: what they said, and
 * Teach, while it's fresh. Once per run; its row on the taskling's page
 * keeps a Teach button. */
function teachOffer(run: Run, entry: SessionEntry): HTMLElement | null {
  const taskling = library.find((t) => t.name === run.taskling);
  if (entry.live || run.status !== "ended" || run.taught_ms || !taskling || "problem" in taskling) return null;
  const steers = readResult(run, entry)?.steers ?? [];
  if (!steers.length) return null;
  const more = steers.length - STEERS_SHOWN;
  const teach = (e: Event) => {
    const button = e.currentTarget as HTMLButtonElement;
    button.disabled = true;
    daemon
      .call("teach.start", { name: run.taskling, session: run.session })
      .then(() => selected === entry.id && showTaskling(run.taskling))
      .catch((error: Error) => {
        button.disabled = false;
        say(`Couldn't start it: ${error.message}`);
      });
  };
  return h(
    "section",
    { id: "teach-offer", "aria-labelledby": "teach-offer-title" },
    h("h2", { id: "teach-offer-title" }, "You corrected this run"),
    h("ul", {}, ...steers.slice(0, STEERS_SHOWN).map((s) => h("li", {}, steered(s))), more > 0 ? h("li", { class: "c3" }, `and ${more} more`) : null),
    h("p", { class: "c2" }, `Claude can suggest a change to ${run.taskling}'s recipe, so you don't have to say it next time. Nothing changes until you apply it.`),
    h("button", { class: "btn primary", type: "button", id: "teach-run", onclick: teach }, "Suggest a change"),
  );
}

/** A folder run's card: once its agent has replied, the file it made with
 * the reply beside it (what to check comes first there), and the other files
 * a click away; until then, the reply's place and the files so far. Null for
 * a repository run, or until the first read is back. */
function resultCard(run: Run, entry: SessionEntry): HTMLElement | null {
  const got = run.folder ? readResult(run, entry) : null;
  if (!run.folder || !got) return null;
  const output = run.folder.output;
  const choice = picked.get(run.id);
  const path = choice !== undefined && got.files.includes(choice) ? choice : got.reply ? mainFile(got.reply, got.files) : null;
  const was = opened.get(run.id);
  if (path !== null && (was?.path !== path || was.at !== got.at)) openFile(run, entry, path, got.at);
  const file = path === null ? null : (opened.get(run.id) ?? null);
  const reply = h(
    "div",
    { class: "reply" },
    got.reply ? prose(got.reply) : h("p", { class: "c3" }, "No reply yet."),
    got.error ? h("p", { class: "bad" }, `Couldn't read all of it: ${got.error}`) : null,
  );
  const files = h(
    "div",
    { class: "files" },
    h("p", { class: "c3" }, got.files.length ? "Files" : "Nothing written yet"),
    got.files.length
      ? h(
          "ul",
          { class: "plain mono" },
          ...got.files.map((f) =>
            h(
              "li",
              {},
              h("button", { class: "link", type: "button", "aria-current": path === f ? "true" : "false", title: `Show ${f}`, onclick: () => (picked.set(run.id, f), renderSession()) }, f),
            ),
          ),
        )
      : null,
    got.more ? h("p", { class: "c3" }, "And more.") : null,
  );
  // The whole path is long and rarely needed: it's there when asked for.
  const where = h("details", { class: "where" }, h("summary", { class: "c3" }, "Folder"), h("p", { class: "mono" }, output));
  // What it shows: a repaint with the same keeps the card (and its scroll).
  const key = JSON.stringify([got.reply, got.files, got.more, got.error, output, file && [file.path, file.text, file.error], entry.live]);
  const card = { id: "result", "aria-label": "What it did", "data-key": key };
  const ended = entry.live ? "" : " ended";
  if (!file) {
    files.append(where);
    return h("section", { ...card, class: ended.trim() }, reply, files);
  }
  reply.append(where);
  return h(
    "section",
    { ...card, class: `open${ended}` },
    h(
      "div",
      { class: "made" },
      files,
      h(
        "div",
        { class: "file" },
        file.error
          ? h("p", { class: "bad" }, file.error)
          : file.text === null
            ? h("p", { class: "c3" }, "Reading…")
            : /\.(md|markdown)$/i.test(file.path)
              ? prose(file.text)
              : h("pre", {}, file.text),
      ),
    ),
    reply,
  );
}

/** What went wrong with the last action on a card, by `cardKey`: a newer
 * checkpoint, or the same one in a new state, starts clean. */
const runErrors = new Map<string, string>();
/** The reason typed into a checkpoint card, by run, kept across repaints. */
const reasons = new Map<string, string>();

/** What has already been seen waiting, so only a change notifies: run
 * checkpoints by `run:oid:state`, terminals by `session:prompt`. */
const noticed = new Set<string>();
/** Notifications start after the first snapshot: what already waited when
 * the page opened isn't news. */
let watching = false;
let lastAttention = -1;

/** Tells the user, through the desktop shell, about runs that ended on
 * their own (news, not waiting: the Dock badge leaves them out) and what newly waits for
 * them, and keeps the Dock badge at how many things wait. */
function noticeWaiting(): void {
  const shell = desktop();
  if (!shell) return;
  let count: number;
  // What waits now. A key leaves `noticed` when its wait ends, so the next
  // wait of the same kind is news again. The text stays generic: a
  // notification can show on the lock screen, so nothing from the work
  // (the agent's summary, the session's first prompt) goes in it.
  const now = new Map<string, [string, string]>();
  for (const run of runs.values()) {
    const c = run.checkpoint;
    if (!c || !DECIDING.includes(c.state)) continue;
    now.set(
      `run:${run.id}:${c.oid}:${c.state}`,
      c.state === "waiting"
        ? [`${run.taskling} is waiting for your approval`, "Open Tasklings to look at its work."]
        : [`Publishing ${run.taskling}'s work stopped`, "Open Tasklings to try again or send it back."],
    );
  }
  for (const entry of sessions) {
    if (!entry.live || entry.waiting === null) continue;
    now.set(`session:${entry.id}:${entry.waiting}`, ["Claude is waiting for you", "A terminal in Tasklings needs an answer."]);
  }
  // Keyed by the reason: the same problem at the next slot isn't news.
  for (const t of needingYou()) now.set(`taskling:${t.name}:${t.needs_you}`, [`${t.name} couldn't start on its own`, "Open Tasklings to see why."]);
  count = now.size;
  for (const run of runs.values()) {
    if (!run.closed) continue;
    now.set(
      `closed:${run.id}`,
      run.closed.why === "finished"
        ? [`${run.taskling} finished`, "Open Tasklings to see what it did."]
        : [`${run.taskling} was stopped before it finished`, "Open Tasklings to see why."],
    );
  }
  for (const key of [...noticed]) if (!now.has(key)) noticed.delete(key);
  for (const [key, [title, body]] of now) {
    if (noticed.has(key)) continue;
    noticed.add(key);
    if (watching) shell.notify(title, body);
  }
  if (count !== lastAttention) {
    lastAttention = count;
    shell.attention(count);
  }
}

function runOf(entry: SessionEntry): Run | undefined {
  return [...runs.values()].find((r) => r.session === entry.term);
}

/** Asked by the desktop shell when the user quits. Terminals outlive the
 * app (Claude Code keeps running in them), so open ones are offered to be
 * closed first. Runs keep going either way: they have their own ×. */
function askQuit(shell: Shell): void {
  const open = sessions.filter((s) => s.live && !runOf(s));
  if (open.length === 0) return shell.quit(true);
  const running = sessions.filter((s) => s.live && runOf(s)).length;
  const plural = (n: number, one: string, many: string) => (n === 1 ? `1 ${one}` : `${n} ${many}`);
  const sheet = h("dialog", { class: "sheet quit", id: "quit", "aria-label": "Quit Tasklings" }) as HTMLDialogElement;
  let answered = false;
  const answer = (go: boolean, close: boolean) => {
    answered = true;
    sheet.close();
    sheet.remove();
    if (!close) return shell.quit(go);
    say(`Closing ${plural(open.length, "terminal", "terminals")}…`);
    void Promise.allSettled(open.map((s) => daemon.call("session.close", { id: s.id }))).then(() => shell.quit(true));
  };
  // Esc, or anything else that closes it, is Cancel.
  sheet.addEventListener("close", () => {
    if (!answered) answer(false, false);
  });
  sheet.append(
    h("header", {}, "Quit Tasklings?"),
    h(
      "div",
      { class: "body" },
      h(
        "p",
        {},
        `${plural(open.length, "terminal is", "terminals are")} still open. Claude Code keeps running in them after you quit, until you close them.` +
          (running ? ` ${plural(running, "run keeps", "runs keep")} going either way.` : ""),
      ),
      h(
        "div",
        { class: "actions" },
        h("button", { class: "btn", type: "button", id: "quit-cancel", onclick: () => answer(false, false) }, "Cancel"),
        h("span", { class: "grow" }),
        h("button", { class: "btn", type: "button", id: "quit-keep", onclick: () => answer(true, false) }, "Keep them and quit"),
        h("button", { class: "btn primary", type: "button", id: "quit-close", onclick: () => answer(true, true) }, "Close them and quit"),
      ),
    ),
  );
  document.body.append(sheet);
  sheet.showModal();
  (sheet.querySelector("#quit-close") as HTMLButtonElement).focus();
}

function notice(text: string): void {
  main.replaceChildren(h("p", { id: "notice", role: "alert" }, text));
}

const MAC = /Mac|iPhone|iPad/.test(navigator.platform);

/** The app's shortcut key: ⌘ on a Mac, so Ctrl keys reach the terminal
 * (Ctrl+K kills a line, Ctrl+T is Claude Code's); elsewhere Ctrl, but not
 * from inside a terminal. */
export function primary(e: KeyboardEvent): boolean {
  if (MAC) return e.metaKey && !e.ctrlKey;
  return e.ctrlKey && !(e.target instanceof Element && e.target.closest(".xterm"));
}

/** A passing message in the status bar: what just happened. */
/** How long the status bar keeps a message: long enough to read twice. */
const SAID_MS = 12_000;
let saying: ReturnType<typeof setTimeout> | undefined;

function say(text: string): void {
  const msg = document.querySelector("#status-msg");
  if (!msg) return;
  msg.textContent = text;
  clearTimeout(saying);
  saying = setTimeout(() => (msg.textContent = ""), SAID_MS);
}

function detail(entry: SessionEntry): string {
  const folder = entry.cwd?.split("/").filter(Boolean).pop() ?? "";
  const turns = entry.turns === 1 ? "1 turn" : `${entry.turns} turns`;
  return folder ? `${folder} · ${turns}` : turns;
}

/** How long ago, as the sidebar says it: 18m, 2h, 1d. */
function age(ms: number | null): string {
  if (!ms) return "";
  const minutes = Math.floor((Date.now() - ms) / 60000);
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${hours}h` : `${Math.floor(hours / 24)}d`;
}

/** A mascot, sized for a sidebar row. */
function mini(look: Parameters<typeof drawn>[0]): HTMLElement {
  return mascot(look, "mini");
}

/** What a waiting row waits for, as its marker shows it: a decision on a
 * commit, publishing that stopped, or a prompt in its terminal. */
function waitingFor(entry: SessionEntry): { kind: "approve" | "fail" | "wait"; why: string } | null {
  const run = runOf(entry);
  const state = run?.checkpoint?.state;
  if (state === "waiting") return { kind: "approve", why: "Waiting for your approval" };
  if (state === "failed" || state === "interrupted") return { kind: "fail", why: "Publishing stopped: needs you" };
  if (entry.live && entry.waiting !== null) return { kind: "wait", why: `Waiting for you · ${entry.waiting}` };
  return null;
}

/** `ambiguous`: another row has the same name, so this one says its folder. */
/** The open terminal whose × is asking "Close it?". */
let closing: string | null = null;

/** Closes an open terminal (it moves to Recent) or takes an ended session
 * off the list; a refusal says why in the status bar. */
function dismiss(entry: SessionEntry): void {
  closing = null;
  const work = entry.live ? daemon.call("session.close", { id: entry.id }) : daemon.call("session.remove", { id: entry.id });
  work
    .then(async () => {
      if (!entry.live && selected === entry.id) goHome();
      sessions = (await daemon.call("session.list", {})).sessions;
      say(entry.live ? `Closed ${rowName(entry)}` : `Removed ${rowName(entry)}`);
    })
    .catch((error: Error) => say(`Couldn't ${entry.live ? "close" : "remove"} it: ${error.message}`))
    .finally(() => {
      shown = "";
      renderSidebar();
    });
}

/** The × on a run's row: stops it if it's running, then removes it. What
 * the daemon refuses (uncommitted work, a commit to decide about) opens the
 * run, where its bar says why and offers the rest. */
function dropRun(entry: SessionEntry, run: Run): void {
  closing = null;
  const refused = (why: string) => {
    if (selected !== entry.id) select(entry.id);
    say(`Couldn't remove it: ${why}`);
  };
  if (DECIDING.includes(run.checkpoint?.state ?? "")) return refused("decide about its commit first");
  (async () => {
    if (entry.live) await daemon.call("run.stop", { id: run.id });
    await removeRun(run, false);
  })()
    .catch((error: Error) => {
      if (error instanceof DaemonError && error.code === ERRORS.needsForce) forceRemove.add(run.id);
      refused(error.message);
    })
    .finally(() => {
      shown = "";
      renderSidebar();
    });
}

function row(entry: SessionEntry, ambiguous = false): HTMLElement {
  const run = runOf(entry);
  if (run && closing === entry.id) {
    return h(
      "div",
      { class: "srow confirm", role: "alertdialog", "aria-label": "Remove run" },
      h("span", { class: "name" }, "Stop and remove it?"),
      h("button", { type: "button", class: "btn small", onclick: () => ((closing = null), (shown = ""), renderSidebar()) }, "Keep"),
      h("button", { type: "button", class: "btn small danger", id: "confirm-remove-run", onclick: () => dropRun(entry, run) }, "Remove"),
    );
  }
  if (!run && closing === entry.id) {
    return h(
      "div",
      { class: "srow confirm", role: "alertdialog", "aria-label": "Close terminal" },
      h("span", { class: "name" }, "Close it? Claude Code stops."),
      h("button", { type: "button", class: "btn small", onclick: () => ((closing = null), (shown = ""), renderSidebar()) }, "Keep"),
      h("button", { type: "button", class: "btn small danger", id: "confirm-close", onclick: () => dismiss(entry) }, "Close"),
    );
  }
  const waits = waitingFor(entry);
  const why = waits ? waits.why : run ? `Run · ${run.taskling}` : detail(entry);
  // A run shows its taskling's mascot (as it was at start, once the taskling
  // is removed); a terminal, its agent.
  const owner = run ? library.find((t) => t.name === run.taskling) : undefined;
  const look = owner && !("problem" in owner) && owner.look ? owner.look : run?.look;
  const badge = run
    ? mini(look ? safeLook(look, defaultLook(run.taskling)) : defaultLook(run.taskling))
    : h("span", { class: "ag", title: "Claude Code" }, "cc");
  const button = h(
    "button",
    {
      type: "button",
      class: entry.live ? "session" : "session ended",
      "data-id": entry.id,
      title: why,
      "aria-current": String(selected === entry.id),
      onclick: () => select(entry.id),
    },
    badge,
    h(
      "span",
      { class: "name" },
      rowName(entry),
      ambiguous && entry.cwd ? h("span", { class: "where" }, ` · ${entry.cwd.split("/").filter(Boolean).pop() ?? entry.cwd}`) : null,
    ),
    waits
      ? h("span", { class: `dot ${waits.kind}`, role: "img", "aria-label": why, title: why })
      : h("span", { class: "meta" }, age(entry.started_ms)),
  );
  const label = run
    ? `${entry.live ? "Stop and remove" : "Remove"} the ${run.taskling} run`
    : entry.live
      ? `Close ${rowName(entry)}`
      : `Remove ${rowName(entry)} from the list`;
  const x = h("button", {
    type: "button",
    class: "x",
    "aria-label": label,
    title: run ? (entry.live ? "Stop and remove run" : "Remove run") : entry.live ? "Close terminal" : "Remove from list",
    onclick: () => {
      if (run && !entry.live) return dropRun(entry, run);
      if (!entry.live) return dismiss(entry);
      closing = entry.id;
      shown = "";
      renderSidebar();
    },
  });
  x.innerHTML = CROSS;
  return h("div", { class: "srow" }, button, x);
}

const CROSS = `<svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><path d="M2 2l6 6M8 2l-6 6" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>`;

/** Identifies what a card shows: the run, the commit and its state. */
function cardKey(run: Run): string {
  const c = run.checkpoint;
  return c ? `${run.id}:${c.oid}:${c.state}` : run.id;
}

/** Why a run's terminal is gone, for its notice. */
const CLOSED = {
  finished: "It ran on its own and finished, so Tasklings closed it. Mark it Done if it did the job.",
  waiting: "It ran on its own and stopped at a prompt nobody could answer, so Tasklings stopped it.",
  too_long: "It ran on its own for too long, so Tasklings stopped it.",
  ended: "This run's terminal has ended.",
} as const;

/** States in which the user still has to decide. */
const DECIDING = ["waiting", "failed", "interrupted"];

/** Asks the daemon, showing a failure on the card; repaints only if the user
 * is still looking at a terminal. */
function runAction(run: Run, work: () => Promise<unknown>): void {
  const key = cardKey(run);
  const mine = generation;
  runErrors.delete(key);
  work()
    .catch((error: Error) => runErrors.set(key, error.message))
    .finally(() => {
      if (mine === generation && !flow && !page) renderSession();
    });
}


/** Runs whose removal was refused over uncommitted work: the next click discards it. */
const forceRemove = new Set<string>();

/** The run being marked done (its ID): asked once, in the bar. */
let confirmingDone: string | null = null;

/** A live run's actions: Done when nothing is waiting for a decision (it did
 * the job with nothing to publish), and Stop. Done asks first, against the
 * run's own done-when; the daemon checks the rest. A run that closed when
 * its agent finished, with nobody watching, offers Done and Remove. */
function doneOrStop(run: Run, live: boolean): HTMLElement {
  const stop = live
    ? h("button", { class: "btn", type: "button", id: "stop-run", title: "Stops its terminal. A stopped run doesn't count as clean.", onclick: () => runAction(run, () => daemon.call("run.stop", { id: run.id })) }, "Stop run")
    : removeButton(run);
  if (run.checkpoint || run.published) return stop;
  if (confirmingDone === run.id) {
    return h(
      "span",
      { class: "range", role: "alertdialog", "aria-label": "Mark done", id: "done-confirm" },
      h("span", { class: "c2" }, run.done_when ? `Did it get to: “${run.done_when}”?` : "Did it do the job?"),
      h("button", { class: "btn", type: "button", onclick: () => ((confirmingDone = null), renderSession()) }, "Not yet"),
      h(
        "button",
        {
          class: "btn primary",
          type: "button",
          id: "done-yes",
          title: live ? "Stops its terminal and counts as a clean run" : "Counts as a clean run",
          onclick: () => {
            confirmingDone = null;
            runAction(run, () => daemon.call("run.done", { id: run.id }));
          },
        },
        "Yes, it's done",
      ),
    );
  }
  return h(
    "span",
    { class: "range" },
    h("button", { class: "btn", type: "button", id: "done-run", title: live ? "It finished with nothing to publish. Stops it and counts as a clean run." : "It did the job. Counts as a clean run.", onclick: () => ((confirmingDone = run.id), renderSession()) }, "Done"),
    stop,
  );
}

/** Removes a finished run: its worktree, its files, and its branch if
 * nothing would be lost. Its terminal leaves the list, so what stays is said
 * in the status bar. */
async function removeRun(run: Run, force: boolean): Promise<void> {
  const done = await daemon.call("run.remove", { id: run.id, force });
  forceRemove.delete(run.id);
  const kept = done.kept_branch ? ` The branch ${done.kept_branch} stays because its commits aren't on the remote.` : "";
  const remote = done.remote_branches.length
    ? ` It published ${done.remote_branches.join(", ")}, which may still be on the remote. Delete ${done.remote_branches.length === 1 ? "it" : "them"} there when you're done.`
    : "";
  say(run.folder ? `Removed the ${run.taskling} run. What it wrote stays in ${run.folder.output}.` : `Removed the ${run.taskling} run.${kept}${remote}`);
}

/** The run bar's Remove: with force once the daemon has said what it would discard. */
function removeButton(run: Run): HTMLElement {
  const force = forceRemove.has(run.id);
  const deciding = DECIDING.includes(run.checkpoint?.state ?? "");
  const remove = () =>
    runAction(run, async () => {
      try {
        await removeRun(run, force);
      } catch (error) {
        if (error instanceof DaemonError && error.code === ERRORS.needsForce) forceRemove.add(run.id);
        throw error;
      }
    });
  return h(
    "button",
    { class: force ? "btn danger" : "btn", type: "button", id: "remove-run", disabled: deciding, title: deciding ? "Decide about its commit first" : false, onclick: remove },
    force ? "Discard changes and remove" : "Remove run",
  );
}

/** Loads what would be published for the card, once per commit. */
function loadDiff(run: Run): void {
  const c = run.checkpoint!;
  const key = diffKey(run);
  if (diffs.has(key) || fetching.has(key) || diffFailed.has(key)) return;
  fetching.add(key);
  runAction(run, async () => {
    try {
      const got = await daemon.call("run.diff", { id: run.id });
      // The checkpoint may have moved on meanwhile: keep only what was asked for.
      if (got.oid === c.oid && got.from === c.from) diffs.set(key, got);
    } catch (error) {
      diffFailed.add(key);
      throw error;
    } finally {
      fetching.delete(key);
    }
  });
}

/** What approving does, said on its button: where the commit goes, or,
 * after a partial failure, the step that's left. `pr`: the remote can host
 * a pull request (from the diff; assumed until it loads, which the button
 * waits for anyway). */
function approveLabel(run: Run, pr: boolean): string {
  const c = run.checkpoint;
  if (c?.push?.ok && run.publish === "pr" && pr) return "Open the draft pull request";
  if (c?.push && !c.push.ok) return run.publish === "branch" ? `Try pushing to ${run.base} again` : "Try pushing again";
  if (c?.state === "interrupted") return "Finish publishing";
  if (run.publish === "branch") return `Push to ${run.base}`;
  return pr ? "Push and open a draft pull request" : "Push the branch";
}

/** The card above a run's terminal: everything that would be published, the
 * agent's account of it, and the decision. */
function checkpointCard(run: Run): HTMLElement | null {
  const c = run.checkpoint;
  if (!c) return null;
  const key = cardKey(run);
  const short = c.oid.slice(0, 7);
  const error = runErrors.get(key);
  const diff = diffs.get(diffKey(run));
  const deciding = DECIDING.includes(c.state);
  if (deciding && !diff) loadDiff(run);
  const outcome = (label: string, o?: { ok: boolean; detail: string }) =>
    o ? h("p", { class: o.ok ? "note" : "note bad" }, `${label}: ${o.detail}`) : null;
  const reason = Object.assign(
    h("input", { type: "text", id: "reject-reason", placeholder: "What should change? (optional)", oninput: (e) => reasons.set(run.id, (e.target as HTMLInputElement).value) }),
    { value: reasons.get(run.id) ?? "" },
  );
  const sendBack = () => {
    const why = reasons.get(run.id)?.trim();
    runAction(run, () => daemon.call("run.reject", { id: run.id, oid: c.oid, ...(why ? { reason: why } : {}) }).then(() => reasons.delete(run.id)));
  };
  const what = diff
    ? [
        h(
          "p",
          { class: "c3" },
          `${diff.total_commits === 1 ? "1 commit" : `${diff.total_commits} commits`} ${
            run.publish === "branch"
              ? `straight onto ${run.base}${diff.remote ? ` on ${diff.remote}` : ""}, with no pull request`
              : `to ${diff.branch}${diff.remote ? ` on ${diff.remote}` : ""}${
                  diff.pull_request ? `, then a draft pull request into ${run.base}` : " (this remote can't host a pull request)"
                }`
          }${diff.total_commits > diff.commits.length ? ` (the newest ${diff.commits.length} listed)` : ""}:`,
        ),
        h("ul", { class: "commits" }, ...diff.commits.map((k) => h("li", {}, h("code", {}, k.oid.slice(0, 7)), " ", k.subject, k.before_run ? h("span", { class: "c3" }, ` (yours, on ${run.base} before the run; not pushed yet)`) : null))),
        h("pre", { class: "diff stat" }, diff.stat),
        h(
          "details",
          {
            open: openPatches.has(diffKey(run)),
            ontoggle: (e: Event) => {
              if ((e.target as HTMLDetailsElement).open) openPatches.add(diffKey(run));
              else openPatches.delete(diffKey(run));
            },
          },
          h("summary", {}, "The changes"),
          h("pre", { class: "diff" }, ...patchLines(diff.patch), diff.truncated ? "\n… (cut short: see the branch for the rest)" : ""),
        ),
      ]
    : diffFailed.has(diffKey(run))
      ? [
          h("p", { class: "note bad" }, "Couldn't load what would be published."),
          h("button", { class: "btn", type: "button", onclick: () => (diffFailed.delete(diffKey(run)), renderSession()) }, "Try again"),
        ]
      : [h("p", { class: "c3" }, "Loading what would be published…")];
  const body: (HTMLElement | null)[] =
    c.state === "published"
      ? run.publish === "branch"
        ? [h("p", {}, `Published ${short} straight onto ${run.base}.`)]
        : [
            h(
              "p",
              {},
              `Published ${short} on ${destination(run)}. `,
              // Only an opened pull request is a link.
              c.pr?.url ? h("a", { href: c.pr.url, target: "_blank", rel: "noopener noreferrer" }, "Open the pull request") : "No pull request: this remote can't host one.",
            ),
          ]
      : c.state === "publishing"
        ? [h("p", {}, `Publishing ${short} ${run.publish === "branch" ? "onto" : "on"} ${destination(run)}…`)]
        : [
            h("p", {}, h("strong", {}, run.taskling), ` wants to publish ${short}.`),
            h("p", { class: "summary" }, c.summary),
            c.state === "interrupted" ? h("p", { class: "note bad" }, "Publishing was interrupted. Try again to finish it, or send it back.") : null,
            c.untracked?.length
              ? h("p", { class: "note" }, `Not in the commit (untracked): ${c.untracked.join(", ")}`)
              : null,
            // A run on its own couldn't ask: what it skipped instead.
            c.refused?.length
              ? h("div", { class: "note warn", id: "refused" }, h("p", {}, "Refused because nobody could answer:"), h("ul", { class: "plain" }, ...c.refused.map((r) => h("li", { class: "mono" }, r))))
              : null,
            outcome("Push", c.push),
            outcome("Pull request", c.pr),
            ...what,
            // Beside the decision, not at the end of a folded patch.
            diff?.truncated
              ? h("p", { class: "note bad", id: "cut-short" }, "The changes above are cut short. Check the branch for the rest before you approve.")
              : null,
            h(
              "div",
              { class: "range decide" },
              reason,
              h("button", { class: "btn", type: "button", id: "reject", onclick: sendBack }, "Send back"),
              h(
                "button",
                // The range shown, too: if it grew since, this card approves nothing.
                { class: "btn primary", type: "button", id: "approve", disabled: !diff, onclick: () => runAction(run, () => daemon.call("run.approve", { id: run.id, oid: c.oid, from: c.from, to: destination(run) })) },
                approveLabel(run, diff?.pull_request ?? true),
              ),
            ),
          ];
  return h(
    "section",
    { id: "checkpoint", "data-key": key, "aria-label": deciding ? "Waiting for approval" : "Publishing" },
    ...body,
    error ? h("p", { class: "note bad", role: "alert" }, error) : null,
  );
}

function tasklingRow(t: TasklingRow): HTMLElement {
  const look = "problem" in t || !t.look ? defaultLook(t.name) : safeLook(t.look, defaultLook(t.name));
  return h(
    "button",
    {
      type: "button",
      class: "session taskling",
      "data-name": t.name,
      title: "problem" in t ? "Doesn't load: see its page" : t.description,
      "aria-current": String(page?.name === t.name),
      onclick: () => showTaskling(t.name),
    },
    mini(look),
    h("span", { class: "name" }, t.name),
    "problem" in t
      ? h("span", { class: "dot wait", role: "img", "aria-label": "Doesn't load" })
      : t.needs_you !== null
        ? h("span", { class: "dot wait", role: "img", "aria-label": "Couldn't start on its own", title: t.needs_you })
        : null,
  );
}

/** The "+" form for a new terminal: open, and the folder typed so far. */
let newTerm: { open: boolean; cwd: string; error: string | null } = { open: false, cwd: "", error: null };

function newTermForm(): HTMLElement {
  const input = Object.assign(
    h("input", {
      type: "text",
      id: "new-term-cwd",
      "aria-label": "Folder for the new terminal",
      placeholder: "Folder, e.g. ~/code/project",
      spellcheck: "false",
      oninput: (e) => (newTerm.cwd = (e.target as HTMLInputElement).value),
      onkeydown: (e) => {
        const key = (e as KeyboardEvent).key;
        if (key === "Enter") openTerminal();
        if (key === "Escape") ((newTerm = { open: false, cwd: "", error: null }), (shown = ""), renderSidebar());
      },
    }),
    { value: newTerm.cwd },
  );
  queueMicrotask(() => input.focus());
  return h(
    "div",
    {},
    h("div", { class: "newterm" }, input, h("button", { class: "btn primary", type: "button", id: "new-term-open", onclick: openTerminal }, "Open")),
    newTerm.error ? h("p", { class: "note bad" }, newTerm.error) : null,
  );
}

/** Starts Claude Code in a new terminal in `cwd` and shows it. */
async function openIn(cwd: string): Promise<void> {
  const { id } = await daemon.call("session.open", { cwd });
  newTerm = { open: false, cwd: "", error: null };
  shown = "";
  select(id);
  say(`Opened Claude Code in ${cwd}`);
}

/** The sidebar form's Open. */
function openTerminal(): void {
  const cwd = newTerm.cwd.trim();
  if (!cwd) return;
  openIn(cwd).catch((error: Error) => {
    newTerm.error = error.message;
    shown = "";
    renderSidebar();
  });
}

function renderSidebar(): void {
  const live = sessions.filter((s) => s.live);
  // Ended sessions with turns, newest first, plus any with an unfinished
  // hatch however old: it must stay reachable to resume.
  // A run waiting for a decision (or that failed to start) stays listed even
  // with no turns.
  const actionable = (s: SessionEntry) => {
    const run = runOf(s);
    return run !== undefined && (DECIDING.includes(run.checkpoint?.state ?? "") || run.status === "failed");
  };
  const ended = sessions.filter((s) => !s.live && (s.turns > 0 || actionable(s)));
  const recent = ended.filter((s, i) => i < RECENT || unfinished.has(s.id) || actionable(s));
  renderChrome();
  // Only when something changed: a rebuild every tick would steal focus and clicks.
  const now = JSON.stringify([live, recent, selected, library, page?.name ?? null, [...runs.values()], newTerm, closing, Math.floor(Date.now() / 60000)]);
  if (now === shown) return;
  shown = now;
  const plus = h(
    "button",
    {
      type: "button",
      class: "hact",
      id: "new-term",
      "aria-label": "New terminal",
      title: "New terminal (⌘T)",
      onclick: () => {
        newTerm = { open: !newTerm.open, cwd: newTerm.cwd || defaultFolder(), error: null };
        shown = "";
        renderSidebar();
      },
    },
  );
  plus.innerHTML = PLUS;
  const section = (...children: (HTMLElement | null)[]) => h("section", {}, ...children.filter((c): c is HTMLElement => c !== null));
  // Rows sharing a name ("New session") also say their folder.
  const names = new Map<string, number>();
  for (const s of [...live, ...recent]) names.set(rowName(s), (names.get(rowName(s)) ?? 0) + 1);
  const rowOf = (s: SessionEntry) => row(s, (names.get(rowName(s)) ?? 0) > 1);
  const onHome = !page && selected === null && !flow;
  sidebar.replaceChildren(
    section(
      h(
        "button",
        { type: "button", class: "home-row", id: "sidebar-home", "aria-current": String(onHome), onclick: goHome },
        h("span", { class: "name" }, "Home"),
      ),
    ),
    section(
      h("h2", {}, h("span", {}, "Terminals"), plus),
      newTerm.open ? newTermForm() : null,
      ...(live.length ? live.map(rowOf) : newTerm.open ? [] : [h("p", { class: "empty" }, "None open.")]),
    ),
    recent.length ? section(h("h2", {}, "Recent"), ...recent.map(rowOf)) : section(),
    section(
      h("h2", {}, h("button", { type: "button", class: "hlink", id: "go-home", title: "All tasklings", onclick: goHome }, "Tasklings")),
      ...(library.length ? library.map(tasklingRow) : [h("p", { class: "empty" }, "None yet.")]),
    ),
  );
}

const PLUS = `<svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="M6 1.5v9M1.5 6h9" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>`;

/** The folder a new terminal starts in by default: the selected one's. */
function defaultFolder(): string {
  return sessions.find((s) => s.id === selected)?.cwd ?? sessions.find((s) => s.cwd)?.cwd ?? "";
}

/** The title bar and the status bar, from what's on screen and what waits. */
function renderChrome(): void {
  const entry = sessions.find((s) => s.id === selected);
  const where = page ? page.name : (entry?.cwd?.split("/").filter(Boolean).pop() ?? "");
  const wtitle = document.querySelector<HTMLElement>("#wtitle");
  if (wtitle) wtitle.replaceChildren(h("b", {}, "Tasklings"), where ? ` — ${where}` : "");
  const decide = [...runs.values()].filter((r) => DECIDING.includes(r.checkpoint?.state ?? "")).length;
  const prompts = sessions.filter((s) => s.live && s.waiting !== null).length;
  const running = [...runs.values()].filter((r) => r.status === "running").length;
  const waiting = decide + prompts + needingYou().length;
  document.querySelector("#status-right")?.replaceChildren(
    ...[
      // Goes to the next thing waiting, each click the one after.
      waiting
        ? h(
            "button",
            { type: "button", class: "link warn", id: "next-waiting", title: "Go to the next thing waiting for you", onclick: goToNextWaiting },
            `${waiting} waiting for you`,
          )
        : null,
      running ? h("span", {}, `${running} ${running === 1 ? "run" : "runs"} going`) : null,
      library.length ? h("span", {}, `${library.length} ${library.length === 1 ? "taskling" : "tasklings"}`) : null,
    ].filter((e): e is HTMLElement => e !== null),
  );
}

function renderSession(): void {
  const entry = sessions.find((s) => s.id === selected);
  if (!entry) {
    attached?.dispose();
    attached = null;
    // A run just started: its terminal shows up once its job has set it up,
    // or the run says why it couldn't.
    const run = [...runs.values()].find((r) => r.session === selected);
    if (run) dropHome();
    if (run?.status === "failed") {
      main.replaceChildren(
        h("p", { id: "notice", role: "alert" }, `This run couldn't start: ${run.start_error ?? "no reason given"}`),
        h("p", {}, removeButton(run)),
      );
      return;
    }
    if (run) {
      main.replaceChildren(h("p", { id: "notice" }, "Starting the run…"));
      return;
    }
    // Nothing on screen: Home (kept while it stays, so typing isn't lost).
    if (!home) {
      const container = h("div", { class: "flow" });
      main.replaceChildren(container);
      home = new Home(container, daemon, {
        open: openIn,
        showTaskling,
        run: (name) => {
          showTaskling(name);
          page?.startRun();
        },
        hatch: (entry) => void openHatch(entry),
        hatchOutside: async (id) => {
          const mine = generation;
          await daemon.call("session.import", { id });
          // Read on a job thread (a transcript can be hundreds of MB): wait
          // for it to be listed, or for its row to say why it wasn't.
          const deadline = Date.now() + IMPORT_WAIT_MS;
          for (;;) {
            const entry = (await daemon.call("session.list", {})).sessions.find((s) => s.id === id);
            // The user went elsewhere meanwhile: it lands under Recent.
            if (generation !== mine) return;
            if (entry) {
              await openHatch(entry);
              return;
            }
            const row = (await daemon.call("session.importable", {})).sessions.find((s) => s.id === id);
            if (row?.error) throw new Error(`Couldn't bring it in: ${row.error}`);
            if (Date.now() > deadline) throw new Error("Still reading it; it'll appear under Recent when done.");
            await new Promise((done) => setTimeout(done, 400));
          }
        },
      });
    }
    refreshHome();
    return;
  }
  dropHome();
  const resume = unfinished.has(entry.id);
  const full = entry.looks_repeatable && !resume;
  const egg = h("span", { style: "display:contents" });
  egg.innerHTML = drawn(defaultLook(entry.title ?? entry.id), "egg", "", true);
  const run = runOf(entry);
  // A run's terminal offers Stop instead of Hatch: its recipe already exists.
  const action = run
    ? entry.live || (run.closed?.why === "finished" && !run.done_ms)
      ? doneOrStop(run, entry.live)
      : removeButton(run)
    : h(
        "button",
        { class: `btn ${full ? "hatch-full" : "hatch-soft"}`, type: "button", id: "hatch", disabled: entry.turns === 0, onclick: () => void openHatch(entry) },
        egg,
        resume ? "Resume hatching" : "Hatch a Taskling",
        h("kbd", {}, "⇧⌘H"),
      );
  // The heading already names the taskling: a run adds only where it works.
  const meta = run ? (run.folder ? (run.folder.output.split("/").pop() ?? "") : run.branch) : detail(entry);
  // The key: its buttons act on the run as it is now.
  const bar = h("div", { class: "bar", "data-key": run ? cardKey(run) : false }, h("h1", {}, rowName(entry)), h("span", { class: "meta" }, meta), h("span", { class: "grow" }), action);
  // A run's card, or, without one, what went wrong with its last action.
  const failure = run && !run.checkpoint ? runErrors.get(cardKey(run)) : undefined;
  const card = (run && checkpointCard(run)) ?? (failure ? h("p", { id: "checkpoint", class: "note bad", role: "alert" }, failure) : null);
  const result = run ? resultCard(run, entry) : null;
  // Terminals are attached by the terminal's ID: after a /clear the session
  // ID changes but the terminal doesn't.
  if (entry.live && attached?.session === entry.term && main.querySelector("#terminal")) {
    // What's on the page after each step, to put the next one after.
    const oldBar = main.querySelector(".bar");
    let last: Element = oldBar ? swap(oldBar, bar) : bar;
    // Not while the reason is being typed (its text is kept, but a repaint
    // would take the caret away); the next repaint catches up.
    const old = main.querySelector<HTMLElement>("#checkpoint");
    const typing = document.activeElement?.id === "reject-reason" && old?.dataset.key === card?.dataset.key;
    if (!card) old?.remove();
    else if (!old) {
      last.after(card);
      last = card;
    } else last = typing ? old : swap(old, card);
    const oldResult = main.querySelector<HTMLElement>("#result");
    if (!result) oldResult?.remove();
    else if (!oldResult) last.after(result);
    else if (oldResult.dataset.key !== result.dataset.key) oldResult.replaceWith(result);
    return;
  }
  attached?.dispose();
  attached = null;
  if (!entry.live) {
    const why =
      run?.status === "failed"
        ? `This run couldn't start: ${run.start_error ?? "it was interrupted while starting"}`
        : run?.folder
          ? `${CLOSED[run.closed?.why ?? "ended"]} What it wrote stays in ${run.folder.output}.`
          : run
            ? `${CLOSED[run.closed?.why ?? "ended"]} ${
                run.started_by === "replay"
                  ? "It was a replay, so nothing is published."
                  : run.remote === null
                  ? `${run.repo} has no remote, so nothing was published: its commits stay on ${run.branch}, for you to merge.`
                  : "Its work stays on its branch."
              }`
            : "This terminal has ended. You can still hatch from it.";
    const compare =
      run?.started_by === "replay" && run.status !== "failed"
        ? h("p", { class: "after" }, h("button", { class: "btn primary", type: "button", id: "compare-run", onclick: () => compareRun(run) }, "Compare with your session"))
        : null;
    main.replaceChildren(...[bar, card, result, run ? teachOffer(run, entry) : null, h("p", { id: "notice" }, why), compare].filter((e): e is HTMLElement => e !== null));
    return;
  }
  const container = h("div", { id: "terminal" });
  main.replaceChildren(...[bar, card, result, container].filter((e): e is HTMLElement => e !== null));
  attached = new Attached(entry.term, container, token);
}

/** Replaces `old` unless `fresh` is the same, and gives the one now on the
 * page: a button replaced while it's held down loses the click, and updates
 * can come every second. */
function swap(old: Element, fresh: Element): Element {
  if (old.outerHTML === fresh.outerHTML) return old;
  old.replaceWith(fresh);
  return fresh;
}

/** A replay's comparison, on its taskling's page. */
function compareRun(run: Run): void {
  showTaskling(run.taskling);
  // `showTaskling` set it.
  page?.compare(run.id);
}

function select(id: string): void {
  generation++;
  page?.dispose();
  page = null;
  selected = id;
  renderSidebar();
  renderSession();
}

function showTaskling(name: string): void {
  generation++;
  dropHome();
  attached?.dispose();
  attached = null;
  page?.dispose();
  selected = null;
  const container = h("div", { class: "flow" });
  main.replaceChildren(container);
  page = new TasklingPage(container, daemon, name, {
    removed: leavePage,
    ran: showRun,
    home: goHome,
    folderOf: (session) => sessions.find((s) => s.id === session)?.cwd ?? null,
    sessions: () => sessions,
  });
  // Opening its page is looking at why it couldn't start.
  const row = library.find((t) => t.name === name);
  if (row && !("problem" in row) && row.needs_you !== null) void daemon.call("automation.seen", { name }).catch((error) => say(`Couldn't mark it seen: ${(error as Error).message}`));
  renderSidebar();
}

/** A run started: show its terminal, which appears with the next sessions update. */
function showRun(session: string, folder: boolean): void {
  const name = page?.name;
  select(session);
  if (name) say(folder ? `Started ${name} in its own folder` : `Started ${name} in its own worktree`);
}

/** The taskling page is gone (removed, here or elsewhere): back Home. */
function leavePage(): void {
  page?.dispose();
  page = null;
  selected = null;
  renderSidebar();
  renderSession();
}

async function refreshUnfinished(): Promise<void> {
  const { hatches } = await daemon.call("hatch.list", {});
  unfinished = new Map();
  // The list is newest first, and stays so per session.
  for (const attempt of hatches) {
    if (attempt.stage !== "installed") unfinished.set(attempt.session, [...(unfinished.get(attempt.session) ?? []), attempt]);
  }
}

/** Where an unfinished attempt is, in the hatch's own words. */
const ATTEMPT_AT: Record<string, string> = { drafting: "drafting the recipe", review: "the recipe", interview: "the questions", finalizing: "the final pass", naming: "naming it" };

/** A session with several hatches under way: which one to go on with. */
function chooseHatch(entry: SessionEntry, attempts: Attempt[]): void {
  generation++;
  attached?.dispose();
  attached = null;
  dropHome();
  const turns = (a: Attempt) => (a.from === a.to ? `Turn ${a.from}` : `Turns ${a.from}–${a.to}`);
  main.replaceChildren(
    h(
      "div",
      { class: "page" },
      h(
        "div",
        { class: "detail", id: "hatch-choice" },
        h("h1", {}, entry.title ?? "This session"),
        h("p", { class: "c2" }, `${attempts.length} unfinished hatches from this session. Continue one, or start another.`),
        h(
          "ul",
          { class: "plain" },
          ...attempts.map((a) =>
            h(
              "li",
              {},
              h("button", { class: "link", type: "button", "data-attempt": a.id, onclick: () => void openHatch(entry, false, a.id) }, turns(a)),
              h("span", { class: "c2" }, a.describe ? ` · ${a.describe}` : ""),
              h("span", { class: "c3" }, ` · at ${ATTEMPT_AT[a.stage] ?? a.stage}`),
            ),
          ),
        ),
        h("div", { class: "range" }, h("button", { class: "btn", type: "button", id: "hatch-new", onclick: () => void openHatch(entry, true) }, "Start a new one")),
      ),
    ),
  );
}

/** `chosen`: the attempt to go on with; otherwise the only one, or a choice
 * when there are several. `fresh` starts a new one. */
async function openHatch(entry: SessionEntry, fresh = false, chosen?: string): Promise<void> {
  if (opening) return; // a double click opens one flow
  const waiting = unfinished.get(entry.id) ?? [];
  if (!fresh && !chosen && waiting.length > 1) {
    chooseHatch(entry, waiting);
    return;
  }
  opening = true;
  const mine = ++generation;
  const resumeId = fresh ? undefined : (chosen ?? waiting[0]?.id);
  let detailOf, resume;
  try {
    [detailOf, resume] = await Promise.all([
      daemon.call("session.turns", { id: entry.id }),
      resumeId ? daemon.call("hatch.get", { id: resumeId }) : Promise.resolve(null),
    ]);
  } finally {
    opening = false;
  }
  if (mine !== generation) return; // the user went elsewhere meanwhile
  attached?.dispose();
  attached = null;
  dropHome();
  document.body.classList.add("takeover");
  // The flow gets its own container, so a late update from a closed flow
  // can never paint over whatever replaced it.
  const container = h("div", { class: "flow" });
  main.replaceChildren(container);
  const started = new HatchFlow(container, daemon, entry, detailOf, {
    close: () => void closeHatch(),
    startOver: (attempt) => void startOver(entry, attempt),
    show: (name) => void showHatched(name, false),
    testRun: (name) => void showHatched(name, true),
  }, resume as Hatch | null);
  flow = started;
}

async function closeHatch(): Promise<void> {
  const mine = ++generation;
  flow?.dispose();
  flow = null;
  document.body.classList.remove("takeover");
  await refreshUnfinished();
  if (mine !== generation) return; // the user went elsewhere meanwhile
  renderSession();
}

/** From a just-hatched taskling: its page, with the Run form open for a
 * test run. */
async function showHatched(name: string, test: boolean): Promise<void> {
  const mine = ++generation;
  await closeHatch();
  // closeHatch bumps the generation once itself; any more is the user.
  if (flow || page || generation !== mine + 1) return;
  showTaskling(name);
  // `showTaskling` set it (the narrowing above can't see that).
  if (test) (page as TasklingPage | null)?.startRun(true);
}

/** Discards exactly the attempt on screen, then starts afresh. */
async function startOver(entry: SessionEntry, attempt: string | null): Promise<void> {
  const mine = ++generation;
  // Closed first, so the `discarded` notification finds nothing to close.
  flow?.dispose();
  flow = null;
  if (attempt) await daemon.call("hatch.discard", { id: attempt });
  await refreshUnfinished();
  if (mine !== generation) return;
  await openHatch(entry, true);
}

async function start(): Promise<void> {
  const found = takeToken();
  const shell = desktop();
  // The app draws the window's controls over the title bar's left end.
  if (shell) {
    document.body.classList.add("desktop");
    (window as unknown as { tasklingsQuit: () => void }).tasklingsQuit = () => askQuit(shell);
  }
  document.addEventListener("keydown", (e) => {
    // ⌘K: the palette; ⌘,: Settings.
    if (!primary(e)) return;
    // Not during a hatch: the palette navigates, and the hatch owns the window.
    if (!e.shiftKey && (e.key.toLowerCase() === "k" || e.key === ",") && palette && settingsSheet && !(flow && e.key !== ",")) {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === ",") void settingsSheet.open();
      else palette.open();
      return;
    }
    // ⌘T: a new terminal (Home's field, or the sidebar's).
    if (e.key.toLowerCase() === "t" && !e.shiftKey && !flow) {
      e.preventDefault();
      e.stopPropagation();
      if (home) home.focus();
      else if (!newTerm.open) document.querySelector<HTMLButtonElement>("#new-term")?.click();
      else document.querySelector<HTMLInputElement>("#new-term-cwd")?.focus();
    }
    // ⇧⌘H hatches the session on screen, as its button does.
    if (e.key.toLowerCase() === "h" && e.shiftKey && !flow && !page) {
      const hatch = main.querySelector<HTMLButtonElement>("#hatch");
      if (hatch && !hatch.disabled) {
        e.preventDefault();
        e.stopPropagation();
        hatch.click();
      }
    }
    // Capturing: the terminal would otherwise take these keys first.
  }, true);
  if (!found) {
    // In the app (a reload consumed the token), the shell has the address.
    if (shell) {
      notice("Reconnecting…");
      shell.reconnect();
    } else {
      notice("Open Tasklings from a terminal with: tasklings open");
    }
    return;
  }
  token = found;
  openLinksOutside();
  try {
    daemon = await Daemon.connect(token);
  } catch (error) {
    if (shell) {
      notice(`Couldn't connect (${(error as Error).message}). Reconnecting…`);
      shell.reconnect();
    } else {
      notice(`Couldn't connect: ${(error as Error).message}. Run tasklings open again.`);
    }
    return;
  }
  palette = new Palette(commands);
  settingsSheet = new SettingsSheet(daemon, say);
  void settingsSheet.load();
  document.querySelector("#cmdk")?.addEventListener("click", () => !flow && palette?.open());
  document.querySelector("#open-settings")?.addEventListener("click", () => void settingsSheet?.open());
  daemon.onClose = () => {
    flow?.dispose();
    flow = null;
    attached?.dispose();
    attached = null;
    document.body.classList.remove("takeover");
    // In the desktop app the shell finds the daemon again (its token
    // changes with it); in a browser, the user opens the new address.
    const shell = desktop();
    if (shell) {
      notice("Tasklings restarted. Reconnecting…");
      shell.reconnect();
    } else {
      notice("Lost the connection. Run tasklings open again.");
    }
  };
  daemon.on("sessions", (list) => {
    sessions = list.sessions;
    noticeWaiting();
    // After a /clear the session ID changes but the terminal doesn't: follow
    // the terminal to its newest, live session.
    const current = sessions.find((s) => s.id === selected);
    if (current && !current.live) {
      const next = sessions.find((s) => s.live && s.term === current.term);
      if (next) selected = next.id;
    }
    renderSidebar();
    if (!flow && !page) renderSession();
  });
  daemon.on("tasklings", (list) => {
    library = list.tasklings;
    // Removed elsewhere, even mid-edit: its page has nothing left to show.
    if (page && !library.some((t) => t.name === page!.name)) {
      leavePage();
      return;
    }
    renderSidebar();
    refreshHome();
    noticeWaiting();
    void page?.reload();
  });
  daemon.on("run", (run) => {
    if (run.status === "removed") runs.delete(run.id);
    else runs.set(run.id, run as Run);
    noticeWaiting();
    renderSidebar();
    if (!flow && !page) renderSession();
  });
  daemon.on("hatch", (attempt) => {
    if (attempt.stage === "discarded") {
      // Discarded in another window: close it here too, and the Hatch
      // button changes back.
      if (flow?.attemptId === attempt.id) void closeHatch();
      void refreshUnfinished().then(() => {
        renderSidebar();
        if (!flow && !page) renderSession();
      });
      return;
    }
    flow?.update(attempt);
  });
  // Each part on its own: without tmux, say, sessions can't be listed, but
  // Home still shows (with the tool table saying what's missing).
  const problems: string[] = [];
  const load = async (what: string, work: () => Promise<void>) => {
    try {
      await work();
    } catch (error) {
      problems.push(`${what}: ${(error as Error).message}`);
    }
  };
  await load("terminals", async () => void (sessions = (await daemon.call("session.list", {})).sessions));
  await load("tasklings", async () => void (library = (await daemon.call("taskling.list", {})).tasklings));
  await load("runs", async () => void (runs = new Map((await daemon.call("run.list", {})).runs.map((r) => [r.id, r]))));
  await load("hatches", refreshUnfinished);
  if (problems.length) say(`Couldn't load ${problems.join("; ")}`);
  noticeWaiting();
  watching = true;
  // A live terminal, else Home; unless the user went somewhere while this
  // loaded (Home included): theirs wins.
  if (generation === 0) selected = sessions.find((s) => s.live)?.id ?? null;
  if (!page && !flow) renderSession();
  renderSidebar();
}

void start();
