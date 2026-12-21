// The TS protocol types against the shared fixtures (rule 15). Each fixture is
// produced by the Rust side; these checks fail if a field the TS code relies
// on is renamed, retyped or dropped.
import { expect, test } from "@playwright/test";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { ERRORS, PROTOCOL } from "../src/common/protocol.js";
import type {
  Answers,
  Browser,
  Hatch,
  Installed,
  Methods,
  Notifications,
  Outcome,
  Run,
  RunResult,
  Section,
  SessionDetail,
  SessionEntry,
  Settings,
  Stage,
  Taskling,
  TasklingRow,
} from "../src/common/protocol.js";

const dir = join(import.meta.dirname, "../../fixtures/protocol");
const load = (name: string) => JSON.parse(readFileSync(join(dir, name), "utf8"));

function checkSession(entry: SessionEntry): void {
  expect(typeof entry.id).toBe("string");
  expect(typeof entry.term).toBe("string");
  expect(typeof entry.live).toBe("boolean");
  expect(entry.cwd === null || typeof entry.cwd === "string").toBe(true);
  expect(entry.started_ms === null || typeof entry.started_ms === "number").toBe(true);
  expect(typeof entry.turns).toBe("number");
  expect(entry.title === null || typeof entry.title === "string").toBe(true);
  expect(entry.waiting === null || typeof entry.waiting === "string").toBe(true);
  expect(typeof entry.looks_repeatable).toBe("boolean");
}

test("every fixture is JSON-RPC 2.0", () => {
  for (const name of readdirSync(dir)) {
    expect(load(name).jsonrpc, name).toBe("2.0");
  }
});

test("hello and status match the TS types", () => {
  expect(load("hello.request.json").params.protocol).toBe(PROTOCOL);
  const hello = load("hello.result.json").result;
  expect(typeof hello.build).toBe("string");
  expect(typeof hello.exe).toBe("string");
  expect(typeof hello.pid).toBe("number");
  const status = load("daemon.status.result.json").result;
  expect(typeof status.started_ms).toBe("number");
  expect(typeof status.clients).toBe("number");
  for (const tool of status.tools) {
    expect(typeof tool.name).toBe("string");
    expect(tool.version === null || typeof tool.version === "string").toBe(true);
    expect(typeof tool.required).toBe("boolean");
    expect(tool.why === null || typeof tool.why === "string").toBe(true);
  }
});

test("sessions match the TS types", () => {
  const pushed = load("sessions.notification.json");
  expect(pushed.method).toBe("sessions");
  expect(pushed.id).toBeUndefined();
  for (const entry of pushed.params.sessions) checkSession(entry);
  expect(typeof load("session.open.result.json").result.id).toBe("string");
  expect(typeof load("session.close.result.json").result.closed).toBe("boolean");
  const remove: Methods["session.remove"]["params"] = load("session.remove.request.json").params;
  expect(Object.keys(remove)).toEqual(["id"]);
  expect(load("session.remove.result.json").result.removed).toBe(true);
  const importable: Methods["session.importable"]["result"] = load("session.importable.result.json").result;
  expect(importable.sessions.map((s) => s.from).sort()).toEqual(["claude", "codex"]);
  for (const row of importable.sessions) expect(row.from === "codex" ? row.bytes === null : typeof row.bytes === "number").toBe(true);
  expect(typeof importable.codex.listing).toBe("boolean");
});

test("a session's turns match the TS types", () => {
  const detail: SessionDetail = load("session.turns.result.json").result;
  expect(typeof detail.looks_repeatable).toBe("boolean");
  expect(["claude-code", "codex"]).toContain(detail.imported?.from);
  const outcomes: Outcome[] = ["ok", "failed", "interrupted", "denied", "declined", "no_result"];
  for (const turn of detail.turns) {
    expect(typeof turn.number).toBe("number");
    expect(typeof turn.finished).toBe("boolean");
    for (const action of turn.actions) {
      expect(typeof action.tool).toBe("string");
      expect(typeof action.what).toBe("string");
      expect(outcomes).toContain(action.outcome);
    }
  }
});

test("hatch messages match the TS types", () => {
  const stages: Stage[] = ["drafting", "review", "interview", "finalizing", "naming", "installed"];
  const hatch: Hatch = load("hatch.notification.json").params;
  expect(stages).toContain(hatch.stage);
  const gone: Notifications["hatch"] = load("hatch.discarded.notification.json").params;
  expect(gone).toEqual({ id: expect.any(String), stage: "discarded" });
  expect(hatch.running === null || [1, 2, 3].includes(hatch.running)).toBe(true);
  const draft = hatch.draft!;
  for (const step of draft.steps) {
    expect(typeof step.text).toBe("string");
    expect(step.turns.every((t) => typeof t === "number")).toBe(true);
  }
  expect(["diff", "summary"]).toContain(draft.checkpoints[0]!.show);
  const question = hatch.questions!.questions[0]!;
  expect(question.topic).toBe("gates");
  expect(question.recommended).toBeNull();
  // The edit request sends a draft back in exactly the shape it came.
  expect(load("hatch.edit.request.json").params.draft).toEqual(draft);
  const back: Methods["hatch.back"]["params"] = load("hatch.back.request.json").params;
  expect(["review", "interview"]).toContain(back.to);
  const answers: Answers = load("hatch.answer.request.json").params.answers;
  for (const answer of answers.answers) {
    expect("option" in answer || "other" in answer).toBe(true);
  }
  const installed: Installed = load("hatch.install.result.json").result;
  expect(Array.isArray(installed.files)).toBe(true);
});

test("a hatch at step 4 carries its answers and what pass 3 changed", () => {
  const naming: Hatch = load("hatch.get.result.json").result;
  expect(naming.stage).toBe("naming");
  for (const answer of naming.answers!.answers) expect("option" in answer || "other" in answer).toBe(true);
  const kinds = naming.changes!.map((c) => c.kind);
  expect(kinds).toContain("step_added");
  expect(kinds).toContain("step_changed");
  expect(kinds).toContain("publish_changed");
  expect(naming.place).toBe("repo");
  expect(naming.browser).toEqual({ sites: [], used: false, acted: false });
  expect(load("hatch.install.request.json").params.browser_actions).toBe("allow");
  expect(load("hatch.discard.result.json").result.discarded).toBe(true);
});

test("library messages match the TS types", () => {
  const rows: TasklingRow[] = load("tasklings.notification.json").params.tasklings;
  const good = rows.find((r) => !("problem" in r))!;
  expect("version" in good && typeof good.version).toBe("number");
  expect(!("problem" in good) && typeof good.needs_you).toBe("string");
  expect(!("problem" in good) && good.place).toBe("repo");
  expect(!("problem" in good) && typeof good.stats.done).toBe("number");
  expect(rows.some((r) => "problem" in r)).toBe(true);
  const got = load("taskling.get.result.json").result;
  const t: Taskling = got.taskling;
  expect(Array.isArray(t.steps) && t.steps.every((s) => typeof s === "string")).toBe(true);
  expect(t.look?.species).toBe("moth");
  expect(load("taskling.save.request.json").params.taskling).toEqual(t);
  // A recipe that never used the browser has no browser section.
  expect(t.tools.browser).toBeUndefined();
  const browser: Browser = load("taskling.save.browser.request.json").params.taskling.tools.browser;
  expect(browser.sites).toEqual(["x.com", "news.ycombinator.com"]);
  expect(["ask", "allow"]).toContain(browser.actions);

  // Versions, runs, stats and exports, as the page reads them.
  const full: Methods["taskling.get"]["result"] = got;
  const sections: Section[] = ["description", "steps", "done_when", "inputs", "rules", "checkpoints", "never", "publish", "tools", "assumed", "trigger", "engine", "model"];
  for (const row of full.history) {
    expect(typeof row.version).toBe("number");
    expect(row.saved_ms === null || typeof row.saved_ms === "number").toBe(true);
    for (const list of [row.changes, row.restores]) if (list) for (const s of list) expect(sections).toContain(s);
  }
  const results: RunResult[] = ["running", "published", "failed", "stopped", "ended"];
  for (const r of full.runs) expect(results).toContain(r.result);
  expect(full.stats.last?.id).toBe(full.runs[0].id);
  // The current row is the recipe on screen.
  expect(full.history[0].version).toBe(t.version);
  expect(full.history[0].restores).toBeNull();
  expect(typeof good.paused === "boolean" && typeof good.stats.total === "number").toBe(true);
  for (const f of full.exports.files) {
    expect(["claude", "agents"]).toContain(f.root);
    expect(["same", "differs", "missing", "unreadable"]).toContain(f.on_disk);
    expect(f.problem === null || typeof f.problem === "string").toBe(true);
  }
  const stages = full.suggestions.map((g) => g.stage);
  expect(stages).toEqual(["ready", "refused"]);
  for (const g of full.suggestions) {
    if (g.stage === "ready") expect(g.proposed.name).toBe(t.name);
    if (g.stage === "refused") expect(g.loosens[0].kind).toBe("never_command_removed");
  }
  const shared: Methods["share.list"]["result"] = load("share.list.result.json").result;
  expect(shared.shared.map((s) => ("problem" in s ? "problem" : s.standing))).toEqual(["update", "problem"]);
  const look: Methods["share.get"]["result"] = load("share.get.result.json").result;
  expect(look.current?.edited).toBe(true);
  expect(look.changes).toEqual(["rules"]);
  const take: Methods["share.add"]["params"] = load("share.add.request.json").params;
  expect(take.text).toBe(look.text);
  const preview: Methods["share.preview"]["result"] = load("share.preview.result.json").result;
  const put: Methods["share.write"]["params"] = load("share.write.request.json").params;
  expect([put.text, put.replaces]).toEqual([preview.text, preview.replaces]);
  const teach: Methods["teach.start"]["params"] = load("teach.start.request.json").params;
  expect(typeof teach.session).toBe("string");
  expect(load("teach.start.result.json").result.id).toBe(full.suggestions[0].id);
  const applyTeach: Methods["teach.apply"]["params"] = load("teach.apply.request.json").params;
  expect(Object.keys(applyTeach).sort()).toEqual(["id", "name"]);
  expect(full.automation.automation?.version).toBe(t.version);
  // Newest first: a skip that needs the user, then a start.
  expect(full.automation.fires[0].needs_you).toBe(true);
  expect(full.automation.fires[1].outcome).toBe("started");
  expect(load("automation.seen.request.json").params).toEqual({ name: "fix-tests" } satisfies Methods["automation.seen"]["params"]);
  const arm: Methods["automation.set"]["params"] = load("automation.set.request.json").params;
  expect("schedule" in arm.automation.when && arm.automation.when.schedule.days).toContain("mon");
  expect(full.automation.fires[2].pr).toBe(7);
  expect(arm.automation.digest).toMatch(/^[0-9a-f]{16}$/);
  expect(arm.automation.force).toBe(true);
  const once: Methods["automation.set"]["params"] = load("automation.set.once.request.json").params;
  expect("once" in once.automation.when && once.automation.when.once.date).toMatch(/^\d{4}-\d{2}-\d{2}$/);
  expect(typeof once.automation.note).toBe("string");
  expect(full.digest).toMatch(/^[0-9a-f]{16}$/);
  const pause: Methods["taskling.pause"]["params"] = load("taskling.pause.request.json").params;
  expect(typeof pause.paused).toBe("boolean");
  const rollback: Methods["taskling.rollback"]["params"] = load("taskling.rollback.request.json").params;
  expect(rollback.to).toBeLessThan(rollback.version);
  const settings: Settings = load("settings.get.result.json").result.settings;
  expect(["system", "light", "dark"]).toContain(settings.theme);
  const set: Methods["settings.set"]["params"] = load("settings.set.request.json").params;
  expect(Object.keys(set.settings)).toEqual(["theme"]);
  const status = load("daemon.status.result.json").result;
  expect(typeof status.claude_settings.problem).toBe("string");
});

test("run messages match the TS types", () => {
  const start: Methods["run.start"]["params"] = load("run.start.request.json").params;
  expect(start.inputs).toEqual({ package: "web" });
  const started: Methods["run.start"]["result"] = load("run.start.result.json").result;
  expect("branch" in started && started.branch).toBe(`tl/${start.taskling}/${started.id}`);
  const runs: Run[] = load("run.list.result.json").result.runs;
  for (const run of runs) {
    expect(["running", "ended"]).toContain(run.status);
    expect(typeof run.started_ms).toBe("number");
    expect(typeof run.remote?.push_url).toBe("string");
    expect(typeof run.session).toBe("string");
    expect(typeof run.done_when).toBe("string");
    expect(run.look?.species).toBe("moth");
  }
  expect(load("run.stop.result.json").result.stopped).toBe(true);
  const done: Methods["run.done"]["params"] = load("run.done.request.json").params;
  expect(Object.keys(done)).toEqual(["id"]);
});

test("folder run messages match the TS types", () => {
  const start: Methods["run.start"]["params"] = load("run.start.folder.request.json").params;
  expect(typeof start.folder).toBe("string");
  expect(start.repo).toBeUndefined();
  expect(typeof start.note).toBe("string");
  const started: Methods["run.start"]["result"] = load("run.start.folder.result.json").result;
  expect("output" in started && started.output.startsWith(`${start.folder}/${start.taskling}-`)).toBe(true);
  const run: Run = load("run.get.folder.result.json").result;
  expect(run.folder?.folder).toBe(start.folder);
  expect(typeof run.folder?.output).toBe("string");
  expect(typeof run.reply).toBe("string");
  expect(run.files?.every((f) => typeof f === "string")).toBe(true);
  expect(typeof run.more_files).toBe("boolean");
  expect(run.result_error).toBeNull();
  expect(run.note).toBe(start.note);
  const file: Methods["run.file"]["params"] = load("run.file.request.json").params;
  expect(file.id).toBe(run.id);
  expect(run.files).toContain(file.path);
  const shown: Methods["run.file"]["result"] = load("run.file.result.json").result;
  expect(shown.path).toBe(file.path);
  expect(typeof shown.text).toBe("string");
});

test("checkpoint messages match the TS types", () => {
  const pushed = load("run.notification.json").params as Run;
  const c = pushed.checkpoint!;
  expect(["waiting", "publishing", "published", "failed", "interrupted"]).toContain(c.state);
  expect(typeof c.from).toBe("string");
  expect(pushed.pushed).toContain(c.oid);
  expect(typeof c.oid).toBe("string");
  expect(typeof c.summary).toBe("string");
  expect(typeof c.push?.ok).toBe("boolean");
  expect(typeof c.pr?.detail).toBe("string");
  const approve: Methods["run.approve"]["params"] = load("run.approve.request.json").params;
  expect(approve.oid).toBe(c.oid);
  const reject: Methods["run.reject"]["params"] = load("run.reject.request.json").params;
  expect(typeof reject.reason).toBe("string");
  expect(reject.oid).toBe(c.oid);
  const gone: Notifications["run"] = load("run.removed.notification.json").params;
  expect(gone.status).toBe("removed");
  const removed: Methods["run.remove"]["result"] = load("run.remove.result.json").result;
  expect(removed.kept_branch).toMatch(/^tl\//);
  const diff: Methods["run.diff"]["result"] = load("run.diff.result.json").result;
  expect(diff.oid).toBe(c.oid);
  expect(diff.commits[0].oid).toBe(c.oid);
  expect(diff.commits[0].before_run).toBe(false);
  expect(typeof diff.from).toBe("string");
  expect(diff.total_commits).toBeGreaterThanOrEqual(diff.commits.length);
  const origin: Methods["taskling.origin"]["result"] = load("taskling.origin.result.json").result;
  expect(origin.start).toMatch(/^[0-9a-f]{40}$/);
  expect(typeof origin.committed).toBe("boolean");
  const replay: Methods["run.start"]["params"] = load("run.start.replay.request.json").params;
  expect(replay.started_by).toBe("replay");
  expect(replay.repo).toBeUndefined();
  const compared: Methods["run.compare"]["result"] = load("run.compare.result.json").result;
  expect(compared.session!.files).toContain("CHANGELOG.md");
  expect(compared.replay.files).toEqual(["pricing.py"]);
  expect(typeof compared.replay.uncommitted).toBe("boolean");
  expect(load("error.needs-force.json").error.code).toBe(ERRORS.needsForce);
  expect(diff.patch).toContain("+Note");
  expect(typeof diff.truncated).toBe("boolean");
});

test("errors carry a numeric code and a message", () => {
  for (const name of readdirSync(dir).filter((n) => n.startsWith("error."))) {
    const { error } = load(name);
    expect(typeof error.code, name).toBe("number");
    expect(typeof error.message, name).toBe("string");
  }
});
