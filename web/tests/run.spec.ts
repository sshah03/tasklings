// A run in a real browser: started from the taskling's page, its terminal
// shows the checkpoint card when the agent asks to publish, and the user
// sends it back, then approves. The agent is played by the test: it commits
// in the run's worktree and calls the checkpoint tool through the real
// `tasklings mcp` bridge. Real git with bare remotes; a stub `gh`.
import { expect, test } from "@playwright/test";
import { execFileSync, spawn } from "node:child_process";
import type { ChildProcessWithoutNullStreams } from "node:child_process";
import { appendFileSync, chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

const BIN = join(import.meta.dirname, "../../target/debug/tasklings");
const SPEC = join(import.meta.dirname, "../../crates/tasklings-core/tests/compile/greenlight/in/taskling.toml");
const home = mkdtempSync(join(tmpdir(), "tl-run-"));
const bin = join(home, "fake-bin");
const env = {
  ...process.env,
  HOME: home,
  TASKLINGS_HOME: home, CODEX_HOME: join(home, ".codex"), CLAUDE_CONFIG_DIR: join(home, ".claude"),
  TASKLINGS_CLAUDE_BIN: join(home, "stub"),
  PATH: `${bin}:${process.env.PATH}`,
  // A local bare repository stands in for GitHub: name the repository.
  TASKLINGS_GH_REPO: "me/project",
  GIT_AUTHOR_NAME: "t",
  GIT_AUTHOR_EMAIL: "t@example.com",
  GIT_COMMITTER_NAME: "t",
  GIT_COMMITTER_EMAIL: "t@example.com",
};
const repo = join(home, "project");

function tasklings(...args: string[]): string {
  return execFileSync(BIN, args, { env, encoding: "utf8" });
}

function git(dir: string, ...args: string[]): string {
  return execFileSync("git", ["-C", dir, ...args], { env, encoding: "utf8" }).trim();
}

/** The bridge, as Claude Code drives it: one JSON-RPC message per line. */
class Bridge {
  private child: ChildProcessWithoutNullStreams;
  private waiting = new Map<number, (reply: { result: { content: { text: string }[]; isError: boolean } }) => void>();
  private next = 1;

  constructor(run: string) {
    this.child = spawn(BIN, ["mcp"], { env: { ...env, TASKLINGS_RUN: run } });
    createInterface({ input: this.child.stdout }).on("line", (line) => {
      const reply = JSON.parse(line);
      this.waiting.get(reply.id)?.(reply);
    });
  }

  call(method: string, params: object): Promise<{ result: { content: { text: string }[]; isError: boolean } }> {
    const id = this.next++;
    this.child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    return new Promise((resolve) => this.waiting.set(id, resolve));
  }

  checkpoint(summary: string): Promise<string> {
    return this.call("tools/call", { name: "checkpoint", arguments: { summary } }).then((r) => r.result.content[0].text);
  }

  close(): void {
    this.child.kill();
  }
}

test.beforeAll(() => {
  writeFileSync(join(home, "stub"), "#!/bin/sh\nexec cat\n");
  chmodSync(join(home, "stub"), 0o755);
  mkdirSync(bin);
  // Opens PR 7 and reports it like GitHub: its head is the branch's tip.
  writeFileSync(
    join(bin, "gh"),
    `#!/bin/sh
state='${join(home, "pr")}'
show() {
  read -r head base < "$state"
  oid=$(git ls-remote "$(git remote get-url --push origin)" "refs/heads/$head" | cut -f1)
  printf '{"url":"https://github.com/me/project/pull/7","headRefOid":"%s","baseRefName":"%s"}' "$oid" "$base"
}
case "$1 $2" in
  "pr create")
    head=; base=; prev=
    for arg in "$@"; do
      case "$prev" in --head) head=$arg ;; --base) base=$arg ;; esac
      prev=$arg
    done
    echo "$head $base" > "$state"
    echo https://github.com/me/project/pull/7 ;;
  "pr view") show ;;
  "pr list") if [ -f "$state" ]; then printf '['; show; printf ']'; fi ;;
  "repo view") echo '{"url":"https://github.com/me/project"}' ;;
esac
`,
  );
  chmodSync(join(bin, "gh"), 0o755);
  mkdirSync(join(home, "tasklings/greenlight"), { recursive: true });
  copyFileSync(SPEC, join(home, "tasklings/greenlight/taskling.toml"));
  mkdirSync(repo);
  git(repo, "init", "--quiet", "-b", "main");
  writeFileSync(join(repo, "README.md"), "hello\n");
  git(repo, "add", ".");
  git(repo, "commit", "--quiet", "-m", "first");
  git(home, "init", "--quiet", "--bare", "origin.git");
  git(repo, "remote", "add", "origin", join(home, "origin.git"));
  git(repo, "push", "--quiet", "origin", "main");
});

test.afterAll(() => {
  tasklings("stop");
  try {
    execFileSync("tmux", ["-S", join(home, "tmux.sock"), "kill-server"]);
  } catch {
    // no server left
  }
});

test("a run asks before publishing, and publishes what the user approves", async ({ page }) => {
  tasklings("rpc", "daemon.status");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);

  // Started from the taskling's page, into its own terminal.
  await page.locator('.session.taskling[data-name="greenlight"]').click();
  await page.locator("#run").click();
  await page.locator("#run-repo").fill(repo);
  await page.locator("#run-input-package").fill("web");
  // Until its terminal is there, the page says only that it's starting: not
  // Home, and not that it ended.
  await page.evaluate(() => {
    const seen = new Set<string>();
    Object.assign(window, { seen });
    new MutationObserver(() => {
      if (document.querySelector("main")?.textContent?.includes("Open Claude Code in")) seen.add("Home");
      const notice = document.querySelector("#notice")?.textContent;
      if (notice) seen.add(notice);
    }).observe(document.body, { subtree: true, childList: true });
  });
  await page.locator("#start-run").click();
  await expect(page.locator(".bar .meta")).toHaveText(/^tl\/greenlight\//);
  // Named after its taskling, not its first prompt (Tasklings' instructions).
  await expect(page.locator(".bar h1")).toHaveText("greenlight");
  await expect(page.locator("#terminal")).toBeVisible();
  expect(await page.evaluate(() => [...(window as unknown as { seen: Set<string> }).seen])).toEqual(["Starting…"]);
  await expect(page.locator("#stop-run")).toBeVisible();
  await expect(page.locator("#done-run")).toBeVisible();
  const [run] = JSON.parse(tasklings("rpc", "run.list")).runs;
  appendFileSync(
    join(home, "traces", `${run.session}.jsonl`),
    JSON.stringify({ v: 1, ts_ms: run.started_ms + 10, event: { session_id: run.session, hook_event_name: "UserPromptSubmit", prompt_id: "p1", prompt: "Run greenlight" } }) + "\n",
  );

  // The agent commits and asks.
  // Long enough that the patch, opened, is taller than the card, and wider.
  writeFileSync(join(run.worktree, "fix.txt"), "fixed\n" + "and more\n".repeat(80) + "wide ".repeat(120) + "\n");
  git(run.worktree, "add", ".");
  git(run.worktree, "commit", "--quiet", "-m", "Fix the flaky test");
  const bridge = new Bridge(run.id);
  await bridge.call("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "test", version: "1" } });
  let answer = bridge.checkpoint("Fixed the flaky test in `total()`.");
  const card = page.locator("#checkpoint");
  await expect(card).toContainText("Ready to publish");
  // It asked to publish: approving or sending back decides, not Done.
  await expect(page.locator("#done-run")).toBeHidden();
  await expect(card.locator(".summary code")).toHaveText("total()");
  // Its own marker: an approval, not a prompt in a terminal.
  await expect(page.locator(".session .dot.approve")).toHaveAttribute("aria-label", "Waiting for your approval");
  await expect(page.locator("#next-waiting")).toHaveText("1 waiting");
  // What would be published loads by itself: the commits, the stat, the patch.
  await expect(card.locator("ul.commits")).toContainText("Fix the flaky test");
  await expect(card.locator("pre.diff.stat")).toContainText("fix.txt");
  await card.getByText("Diff", { exact: true }).click();
  await expect(card.locator("details pre.diff")).toContainText("+fixed");
  // Added lines are marked as added; git's own lines aren't.
  await expect(card.locator("details pre.diff .a").first()).toHaveText("+fixed\n");
  await expect(card.locator("details pre.diff .k").first()).toContainText("diff --git");
  // However long the patch, the decision is in sight, and the stat isn't
  // squeezed to make room for it.
  await expect(page.locator("#approve")).toBeInViewport({ ratio: 1 });
  await expect.poll(async () => (await card.locator("pre.diff.stat").boundingBox())?.height ?? 0).toBeGreaterThan(30);

  // Sent back with a reason: the agent hears it.
  await page.locator("#reject-reason").fill("add a regression test");
  await page.locator("#reject").click();
  expect(await answer).toContain("add a regression test");
  await expect(card).toBeHidden();

  // Asked again, and approved: Tasklings pushes and opens the PR.
  writeFileSync(join(run.worktree, "fix.test.txt"), "test\n");
  git(run.worktree, "add", ".");
  git(run.worktree, "commit", "--quiet", "-m", "Add a regression test");
  answer = bridge.checkpoint("Fixed it, with a test.");
  await expect(card).toContainText("Fixed it, with a test.");
  await expect(card.locator("ul.commits li")).toHaveCount(2);
  // The button says what approving does.
  await expect(page.locator("#approve")).toHaveText("Push and open a draft pull request");
  await page.locator("#approve").click();
  await expect(card).toContainText("Published");
  await expect(card.getByRole("link", { name: "Open the pull request" })).toHaveAttribute("href", "https://github.com/me/project/pull/7");
  expect(await answer).toContain("https://github.com/me/project/pull/7");
  expect(git(join(home, "origin.git"), "rev-parse", run.branch)).toBe(git(run.worktree, "rev-parse", "HEAD"));
  bridge.close();

  // Stopped: it had to be sent back, so its screen offers to teach that,
  // quoting the reason. Once is enough.
  await expect(page.locator("#teach-offer")).toHaveCount(0);
  // An update arriving while the button is held down doesn't lose the click.
  await page.locator("#stop-run").hover();
  await page.mouse.down();
  appendFileSync(
    join(home, "traces", `${run.session}.jsonl`),
    JSON.stringify({ v: 1, ts_ms: run.started_ms + 11, event: { session_id: run.session, hook_event_name: "Stop", prompt_id: "p1", last_assistant_message: "Published." } }) + "\n",
  );
  const replies = () => JSON.parse(tasklings("rpc", "session.list")).sessions.find((s: { id: string }) => s.id === run.session).replies;
  await expect.poll(replies).toBe(1);
  await page.waitForTimeout(1500); // the daemon pushes once a second
  await page.mouse.up();
  // The page learns the terminal is gone from the daemon's next look at tmux,
  // which a busy machine can hold up.
  await expect(page.locator("#notice")).toContainText("Ended.", { timeout: 15_000 });
  await expect(page.locator("#teach-offer li")).toHaveText(["Sent back: “add a regression test”"]);
  if (process.env.SHOTS) await page.screenshot({ path: join(process.env.SHOTS, "27-teach-offer.png") });
  await page.locator("#teach-run").click();
  const suggestion = page.locator(".suggestion");
  await expect(suggestion).toContainText("From your corrections in a run");
  await suggestion.getByRole("button", { name: "Dismiss" }).click();
  await expect(suggestion).toHaveCount(0);
  await page.locator(`.session[data-id="${run.session}"]`).click();
  await expect(page.locator("#notice")).toBeVisible();
  await expect(page.locator("#teach-offer")).toHaveCount(0);

  // Then removed: its pushed branch goes too, and nothing is left but the
  // terminal's history.
  await page.locator("#remove-run").click();
  // Its terminal leaves the list, and the status bar says what stays on the
  // remote: deleting it there is the user's call.
  await expect(page.locator("#status-msg")).toContainText(`It published ${run.branch}, which may still be on the remote.`);
  await expect(page.locator(`.session[data-id="${run.session}"]`)).toHaveCount(0);
  expect(JSON.parse(tasklings("rpc", "run.list")).runs).toEqual([]);
  expect(git(repo, "branch", "--list", run.branch)).toBe("");
});

test("a run with nothing to publish is marked done once its agent finishes", async ({ page }) => {
  tasklings("rpc", "daemon.status");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  const started = JSON.parse(tasklings("rpc", "run.start", JSON.stringify({ taskling: "greenlight", repo, inputs: { package: "web" } })));
  let run = JSON.parse(tasklings("rpc", "run.get", JSON.stringify({ id: started.id })));
  for (let i = 0; run.status === "starting" && i < 100; i++) {
    await page.waitForTimeout(100);
    run = JSON.parse(tasklings("rpc", "run.get", JSON.stringify({ id: started.id })));
  }
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator(`.session[data-id="${run.session}"]`).click();
  await expect(page.locator("#done-run")).toBeVisible();

  // Asked once, against the run's own done-when.
  await page.locator("#done-run").click();
  await expect(page.locator("#done-confirm")).toContainText(`Done when: “${run.done_when}”`);
  // Its agent never finished a turn: refused, and it keeps running.
  await page.locator("#done-yes").click();
  await expect(page.locator("#checkpoint.bad")).toContainText("hasn't finished its turn");
  await expect(page.locator("#stop-run")).toBeVisible();

  // Its agent finishes; now Done stops it.
  const at = run.started_ms + 10;
  const line = (ts: number, event: object) => JSON.stringify({ v: 1, ts_ms: ts, event: { session_id: run.session, ...event } }) + "\n";
  appendFileSync(
    join(home, "traces", `${run.session}.jsonl`),
    line(at, { hook_event_name: "UserPromptSubmit", prompt_id: "p1", prompt: "Run greenlight" }) + line(at + 1, { hook_event_name: "Stop", prompt_id: "p1", last_assistant_message: "Done." }),
  );
  await page.locator("#done-run").click();
  await page.locator("#done-yes").click();
  await expect(page.locator("#remove-run")).toBeVisible();
  const got = JSON.parse(tasklings("rpc", "taskling.get", JSON.stringify({ name: "greenlight" })));
  const record = got.runs.find((r: { id: string }) => r.id === run.id);
  expect([record.result, record.clean]).toEqual(["done", true]);
  // Nothing was corrected: nothing to teach.
  expect(JSON.parse(tasklings("rpc", "run.get", JSON.stringify({ id: run.id }))).steers).toEqual([]);
  await expect(page.locator("#teach-offer")).toHaveCount(0);
  await page.locator("#remove-run").click();
});

test("a run in a repository with no remote says where its commits are", async ({ page }) => {
  const local = join(home, "local");
  mkdirSync(local);
  git(local, "init", "--quiet", "-b", "main");
  writeFileSync(join(local, "README.md"), "hello\n");
  git(local, "add", ".");
  git(local, "commit", "--quiet", "-m", "first");
  tasklings("rpc", "daemon.status");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  const started = JSON.parse(tasklings("rpc", "run.start", JSON.stringify({ taskling: "greenlight", repo: local, inputs: { package: "web" } })));
  let run = JSON.parse(tasklings("rpc", "run.get", JSON.stringify({ id: started.id })));
  for (let i = 0; run.status === "starting" && i < 100; i++) {
    await page.waitForTimeout(100);
    run = JSON.parse(tasklings("rpc", "run.get", JSON.stringify({ id: started.id })));
  }
  expect(run.remote).toBeNull();
  const line = (ts: number, event: object) => JSON.stringify({ v: 1, ts_ms: ts, event: { session_id: run.session, ...event } }) + "\n";
  appendFileSync(
    join(home, "traces", `${run.session}.jsonl`),
    line(run.started_ms + 10, { hook_event_name: "UserPromptSubmit", prompt_id: "p1", prompt: "Run greenlight" }) +
      line(run.started_ms + 11, { hook_event_name: "Stop", prompt_id: "p1", last_assistant_message: "Committed." }),
  );
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator(`.session[data-id="${run.session}"]`).click();
  await page.locator("#done-run").click();
  await page.locator("#done-yes").click();
  await expect(page.locator("#notice")).toHaveText(
    `Ended. ${run.repo} has no remote, so nothing was published. The commits are on ${run.branch}.`,
  );
  await page.locator("#remove-run").click();
  await expect(page.locator(`.session[data-id="${run.session}"]`)).toHaveCount(0);
});

test("a run's row in the list stops and removes it", async ({ page }) => {
  tasklings("rpc", "daemon.status");
  tasklings("rpc", "taskling.look", JSON.stringify({ name: "greenlight", look: { species: "moth", body: "#3E8E86", shell: "#E2B13C", pattern: "dots", eyes: "round" } }));
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  const started = JSON.parse(tasklings("rpc", "run.start", JSON.stringify({ taskling: "greenlight", repo, inputs: { package: "web" } })));
  let run = JSON.parse(tasklings("rpc", "run.get", JSON.stringify({ id: started.id })));
  for (let i = 0; run.status === "starting" && i < 100; i++) {
    await page.waitForTimeout(100);
    run = JSON.parse(tasklings("rpc", "run.get", JSON.stringify({ id: started.id })));
  }
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  const row = page.locator(".srow", { has: page.locator(`.session[data-id="${run.session}"]`) });
  // Removing its taskling (this file's last test, so nothing after needs it)
  // leaves the row's mascot as it was.
  const mascot = row.locator(".session > :first-child");
  // (Its clip-path IDs are numbered afresh on every repaint.)
  const drawn = async () => (await mascot.innerHTML()).replace(/[elc]v\d+/g, "id");
  const before = await drawn();
  expect(before).toContain("#3E8E86");
  tasklings("rpc", "taskling.remove", JSON.stringify({ name: "greenlight" }));
  await expect(page.locator('.session.taskling[data-name="greenlight"]')).toHaveCount(0);
  expect(await drawn()).toBe(before);
  // Asked first, since it's running; Cancel leaves it alone.
  await row.getByRole("button", { name: "Stop and remove the greenlight run" }).click();
  await page.getByRole("button", { name: "Cancel" }).click();
  await row.getByRole("button", { name: "Stop and remove the greenlight run" }).click();
  await page.locator("#confirm-remove-run").click();
  await expect(page.locator("#status-msg")).toHaveText("Removed the greenlight run.");
  await expect(page.locator(`.session[data-id="${run.session}"]`)).toHaveCount(0);
  expect(JSON.parse(tasklings("rpc", "run.list")).runs).toEqual([]);
  expect(existsSync(run.worktree)).toBe(false);
});

test("a replay starts where the session did, and its page compares the two", async ({ page }) => {
  // The session the taskling came from: one prompt, one commit. The user
  // committed more since.
  const at = (seconds: number, ...args: string[]) =>
    execFileSync("git", ["-C", repo, ...args], { env: { ...env, GIT_COMMITTER_DATE: `@${seconds} +0000` }, encoding: "utf8" });
  const now = Math.floor(Date.now() / 1000);
  const session = "0b5f1c9e-6f0b-4d1c-9a55-6f2f3c1d7e10";
  const start = git(repo, "rev-parse", "HEAD");
  const line = (seconds: number, name: string) =>
    JSON.stringify({ v: 1, ts_ms: seconds * 1000, event: { session_id: session, hook_event_name: name, prompt_id: "p1", prompt: "Fix the total", cwd: repo } }) + "\n";
  for (const [after, file, text] of [[20, "pricing.py", "total = price * quantity\n"], [20, "CHANGELOG.md", "- Fix the total\n"], [40, "later.txt", "later\n"]] as const) {
    writeFileSync(join(repo, file), text);
    at(now + after, "add", ".");
    at(now + after, "commit", "--quiet", "-m", `Change ${file}`);
  }
  mkdirSync(join(home, "traces"), { recursive: true });
  writeFileSync(join(home, `traces/${session}.jsonl`), line(now + 10, "UserPromptSubmit") + line(now + 30, "Stop"));
  // An earlier test may have removed the taskling.
  mkdirSync(join(home, "tasklings/greenlight"), { recursive: true });
  copyFileSync(SPEC, join(home, "tasklings/greenlight/taskling.toml"));
  writeFileSync(join(home, "tasklings/greenlight/source.json"), JSON.stringify({ session, from: 1, to: 1 }));

  tasklings("rpc", "daemon.status");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator('.session.taskling[data-name="greenlight"]').click();
  await page.locator("#run").click();
  await expect(page.locator("#from-branch")).toBeChecked();
  await page.locator("#from-session").check();
  await expect(page.locator("#origin")).toContainText(start.slice(0, 7));
  await expect(page.locator("#run-repo")).toHaveCount(0);
  await expect(page.locator("#run-note")).toHaveCount(0);
  if (process.env.SHOTS) await page.screenshot({ path: join(process.env.SHOTS, "20-replay-form.png") });
  await page.locator("#start-run").click();
  await expect(page.locator(".bar .meta")).toHaveText(/^tl\/greenlight\//);
  const run = JSON.parse(tasklings("rpc", "run.list")).runs.find((r: { started_by: string }) => r.started_by === "replay");
  await expect.poll(() => JSON.parse(tasklings("rpc", "run.get", JSON.stringify({ id: run.id }))).status).toBe("running");
  expect(git(run.worktree, "rev-parse", "HEAD")).toBe(start);

  // It makes the same fix, and forgets the changelog.
  writeFileSync(join(run.worktree, "pricing.py"), "total = price * quantity\n");
  git(run.worktree, "add", ".");
  git(run.worktree, "commit", "--quiet", "-m", "Fix the total");
  await page.locator("#stop-run").click();
  // Its ended screen says why nothing went out, and leads to the comparison.
  await expect(page.locator("#notice")).toContainText("A replay publishes nothing.");
  await expect(page.locator("#notice")).not.toContainText("for you to merge");
  if (process.env.SHOTS) await page.screenshot({ path: join(process.env.SHOTS, "22-replay-ended.png") });
  await page.locator("#compare-run").click();
  const table = page.locator("#compare tbody tr");
  await expect(table).toHaveCount(2);
  await expect(table.filter({ hasText: "CHANGELOG.md" }).locator("td")).toHaveText(["CHANGELOG.md", "Changed", "—"]);
  await expect(table.filter({ hasText: "pricing.py" }).locator("td")).toHaveText(["pricing.py", "Changed", "Changed"]);
  await expect(page.locator("pre.diff .d", { hasText: "- Fix the total" })).toBeVisible();
  if (process.env.SHOTS) await page.screenshot({ path: join(process.env.SHOTS, "21-compare.png") });
  await page.locator("#compare-close").click();
  await expect(page.locator("#runs")).toContainText("replay");
  await page.locator(`[data-compare="${run.id}"]`).click();
  await expect(table).toHaveCount(2);
});
