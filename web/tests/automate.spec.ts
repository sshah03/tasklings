// Automating a taskling from its page (once, on a schedule or on CI
// failures): once it has 3 clean runs, or before, warned beside the button.
import { expect, test } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { appendFileSync, chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BIN = join(import.meta.dirname, "../../target/debug/tasklings");
const SPEC = join(import.meta.dirname, "../../crates/tasklings-core/tests/compile/greenlight/in/taskling.toml");
const home = mkdtempSync(join(tmpdir(), "tl-"));
const stub = join(home, "stub");
const env = { ...process.env, HOME: home, TASKLINGS_HOME: home, CODEX_HOME: join(home, ".codex"), CLAUDE_CONFIG_DIR: join(home, ".claude"), TASKLINGS_CLAUDE_BIN: stub };

function tasklings(...args: string[]): string {
  return execFileSync(BIN, args, { env, encoding: "utf8" });
}

test.afterAll(() => {
  tasklings("stop");
  try {
    execFileSync("tmux", ["-S", join(home, "tmux.sock"), "kill-server"]);
  } catch {
    // no server left
  }
});

test("a taskling with 3 clean runs can be put on a schedule and taken off it", async ({ page }) => {
  mkdirSync(join(home, "tasklings/greenlight"), { recursive: true });
  copyFileSync(SPEC, join(home, "tasklings/greenlight/taskling.toml"));
  writeFileSync(stub, "#!/bin/sh\nexec cat\n");
  chmodSync(stub, 0o755);
  mkdirSync(join(home, ".claude"), { recursive: true });
  writeFileSync(join(home, ".claude/settings.json"), JSON.stringify({ permissions: { defaultMode: "default" } }));
  tasklings("rpc", "daemon.status");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator('.session.taskling[data-name="greenlight"]').click();
  await expect(page.locator("#automation")).toContainText("0 of 3 recommended clean runs");
  // What its runs may do, exactly: `git:*` is dropped (it would approve a push).
  const permissions = page.locator("section #permissions");
  await expect(permissions).toContainText("Bash(git commit:*)");
  await expect(permissions).not.toContainText("Bash(git:*)");
  // In default mode Claude Code asks, which a run on its own can't answer.
  await expect(permissions.locator("#mode-warning")).toHaveText("A run on its own would stop and wait; auto mode avoids that.");
  // A repository with a main branch to run in.
  const repo = join(home, "repo");
  mkdirSync(repo);
  const git = (...args: string[]) => execFileSync("git", ["-C", repo, ...args], { env: { ...env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@example.com", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@example.com" } });
  git("init", "--quiet", "-b", "main");
  git("commit", "--quiet", "--allow-empty", "-m", "Start");

  // Before then, only by choosing it, warned, and it stays visible.
  await page.locator("#automate").click();
  await expect(page.locator("#automate")).toHaveCount(0);
  // The warning sits beside the button that arms it.
  await expect(page.locator(".pfoot #anyway-warning")).toContainText("0 of 3 recommended clean runs");
  await expect(page.locator("#save-automation")).toHaveText("Save schedule");
  // Scheduling shows the same permissions, with what a run on its own refuses.
  await expect(page.locator(".fld #permissions")).toContainText("Pre-approved");
  await page.locator("#plan-repo").fill(repo);
  await page.locator("#plan-base").fill("main");
  // Claude Code would ask whether to trust a repository it hasn't been told to.
  await page.locator("#save-automation").click();
  await expect(page.getByText("run it there by hand once and answer yes")).toBeVisible();
  writeFileSync(join(home, ".claude/.claude.json"), JSON.stringify({ projects: { [realpathSync(repo)]: { hasTrustDialogAccepted: true } } }));
  await page.locator("#save-automation").click();
  await expect(page.locator("#armed-anyway")).toHaveText("Armed anyway, with 0 of 3 clean runs.");
  expect(readFileSync(join(home, "tasklings/greenlight/automation.toml"), "utf8")).toContain("forced = true");
  // Changing it asks again: the form warns again.
  await page.locator("#automation").getByRole("button", { name: "Change…" }).click();
  await expect(page.locator("#anyway-warning")).toBeVisible();
  await page.getByRole("button", { name: "Cancel" }).click();
  await page.locator("#unautomate").click();
  await expect(page.locator("#automation")).toContainText("0 of 3 recommended clean runs");
  await expect(page.locator("#automate")).toHaveText("Automate…");

  // Three clean runs on record (as the ledger keeps removed runs).
  const now = Date.now();
  writeFileSync(
    join(home, "tasklings/greenlight/runs.jsonl"),
    [0, 1, 2].map((i) => JSON.stringify({ v: 1, id: `c${i}`, version: 1, started_ms: now + i, ended_ms: now + i, result: "published", branch: "tl/x", started_by: "manual", clean: true, judged: 3 }) + "\n").join(""),
  );
  // Opening the page again reads it again.
  await page.locator("#crumb-home").click();
  await page.locator('.session.taskling[data-name="greenlight"]').click();
  await page.locator("#automate").click();
  await expect(page.locator("#anyway-warning")).toHaveCount(0);
  await expect(page.locator("#save-automation")).toHaveText("Save schedule");
  await page.locator("#plan-repo").fill(repo);
  await page.locator("#plan-base").fill("main");
  await page.locator('[data-day="mon"]').uncheck();
  await page.locator("#save-automation").click();
  await expect(page.locator("#automation")).toContainText("Runs Tue, Wed, Thu, Fri at 09:00");
  await expect(page.locator(".facts")).toContainText("On a schedule");
  // Paused, it says so everywhere, and nothing is "next".
  await page.locator("#pause").click();
  await expect(page.locator(".facts")).toContainText("Paused");
  await expect(page.locator("#automation-paused")).toBeVisible();
  await expect(page.locator("#automation")).not.toContainText("Next:");
  await page.locator("#pause").click();
  await expect(page.locator(".facts")).toContainText("On a schedule");
  expect(readFileSync(join(home, "tasklings/greenlight/automation.toml"), "utf8")).toContain('days = [\n    "tue"');

  // A start that needs the user to fix something waits for them like an
  // approval does, until they open its page. (Written as a 9:00 skip would
  // write it; pausing and resuming from the CLI tells the page.)
  await page.locator("#crumb-home").click();
  appendFileSync(
    join(home, "tasklings/greenlight/fires.jsonl"),
    JSON.stringify({ v: 1, ts_ms: Date.now(), slot: { day: 20774, minute: 540 }, outcome: "skipped", why: "Claude Code would ask whether to trust it", needs_you: true }) + "\n",
  );
  tasklings("rpc", "taskling.pause", JSON.stringify({ name: "greenlight", paused: true }));
  tasklings("rpc", "taskling.pause", JSON.stringify({ name: "greenlight", paused: false }));
  await expect(page.locator("#next-waiting")).toHaveText("1 waiting for you");
  const row = page.locator('.session.taskling[data-name="greenlight"]');
  await expect(row.getByRole("img", { name: "Couldn't start on its own" })).toBeVisible();
  await page.locator("#next-waiting").click();
  await expect(page.locator("#automation")).toContainText("Claude Code would ask whether to trust it");
  await expect(page.locator("#next-waiting")).toHaveCount(0);
  await expect(row.getByRole("img", { name: "Couldn't start on its own" })).toHaveCount(0);

  // Or on CI failures instead.
  await page.locator("#automation").getByRole("button", { name: "Change…" }).click();
  await page.locator('[data-on="ci"]').check();
  await page.locator("#save-automation").click();
  await expect(page.locator("#automation")).toContainText("Runs when a required check fails on one of your pull requests");
  await expect(page.locator(".facts")).toContainText("When CI fails on your pull requests");

  // Armed at the gate: nothing says "anyway".
  await expect(page.locator("#armed-anyway")).toHaveCount(0);
  expect(readFileSync(join(home, "tasklings/greenlight/automation.toml"), "utf8")).not.toContain("forced");

  // Or once, tomorrow, with a note for the run.
  await page.locator("#automation").getByRole("button", { name: "Change…" }).click();
  await page.locator('[data-on="once"]').check();
  await expect(page.locator("#plan-date")).toHaveValue(/^\d{4}-\d{2}-\d{2}$/);
  await expect(page.locator("#save-automation")).toHaveText("Schedule run");
  await page.locator("#plan-repo").fill(repo);
  await page.locator("#plan-base").fill("main");
  await page.locator("#plan-message").fill("Only the payments package this time.");
  await page.locator("#save-automation").click();
  await expect(page.locator("#automation")).toContainText("Runs once,");
  await expect(page.locator("#automation-note")).toContainText("Only the payments package this time.");
  await expect(page.locator(".facts")).toContainText("Once:");
  expect(readFileSync(join(home, "tasklings/greenlight/automation.toml"), "utf8")).toContain('note = "Only the payments package this time."');
  await page.locator("#unautomate").click();
  await expect(page.locator("#automation")).toContainText("3 clean runs.");
  await expect(page.locator("#automate")).toHaveText("Automate…");
});
