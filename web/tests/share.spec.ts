// Sharing through a repository: one person writes the recipe into it, and
// another, whose Tasklings has worked there, looks it over, adds it, and
// later takes the update.
import { expect, test, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { appendFileSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BIN = join(import.meta.dirname, "../../target/debug/tasklings");
const SPEC = join(import.meta.dirname, "../../crates/tasklings-core/tests/compile/greenlight/in/taskling.toml");
const dirs = [mkdtempSync(join(tmpdir(), "tl-")), mkdtempSync(join(tmpdir(), "tl-"))] as const;
const [alice, bob] = dirs;
const repo = join(realpathSync(mkdtempSync(join(tmpdir(), "tl-repo-"))), "site");
const file = join(repo, ".tasklings/greenlight.toml");

function tasklings(home: string, ...args: string[]): string {
  // Skills export into $HOME: never the real one.
  const env = { ...process.env, HOME: home, TASKLINGS_HOME: home, CODEX_HOME: join(home, ".codex"), CLAUDE_CONFIG_DIR: join(home, ".claude"), TASKLINGS_CLAUDE_BIN: "/bin/cat" };
  return execFileSync(BIN, args, { env, encoding: "utf8" });
}
const rpc = (home: string, method: string, params: unknown = {}) => JSON.parse(tasklings(home, "rpc", method, JSON.stringify(params)));

async function open(page: Page, home: string): Promise<void> {
  rpc(home, "daemon.status");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
}

test.afterAll(() => {
  for (const home of dirs) {
    tasklings(home, "stop");
    try {
      execFileSync("tmux", ["-S", join(home, "tmux.sock"), "kill-server"], { stdio: "ignore" });
    } catch {
      // no server left
    }
  }
});

test("a taskling is shared, looked over, added and updated", async ({ page }) => {
  mkdirSync(repo, { recursive: true });
  execFileSync("git", ["init", "-q", repo]);
  mkdirSync(join(alice, "tasklings/greenlight"), { recursive: true });
  copyFileSync(SPEC, join(alice, "tasklings/greenlight/taskling.toml"));
  mkdirSync(join(bob, "traces"), { recursive: true });
  const id = "5a5a5a5a-0000-4000-8000-000000000001";
  appendFileSync(join(bob, `traces/${id}.jsonl`), JSON.stringify({ v: 1, ts_ms: 1763460000000, term: id, event: { session_id: id, hook_event_name: "SessionStart", source: "startup", cwd: repo } }) + "\n");

  // Sharing shows the file first, and writes only on the second click.
  await open(page, alice);
  await page.locator('.session.taskling[data-name="greenlight"]').click();
  await page.locator("#more summary").click();
  await page.locator("#share").click();
  await expect(page.locator("#share-write")).toBeDisabled();
  await page.locator("#share-repo").fill("/");
  await page.locator("#share-look").click();
  await expect(page.locator(".note.bad")).toContainText("isn't in a git repository");
  await page.locator("#share-repo").fill(repo);
  await page.locator("#share-look").click();
  await expect(page.locator("#share-preview")).toContainText('name = "greenlight"');
  await expect(page.locator("#share-ignored")).toHaveCount(0);
  // Where git ignores the file, teammates would never get it.
  writeFileSync(join(repo, ".git/info/exclude"), ".tasklings\n");
  await page.locator("#share-look").click();
  await expect(page.locator("#share-ignored")).toContainText("committing won't include it");
  writeFileSync(join(repo, ".git/info/exclude"), "");
  await page.locator("#share-look").click();
  await expect(page.locator("#share-ignored")).toHaveCount(0);
  if (process.env["SHOTS"]) await page.screenshot({ path: join(process.env["SHOTS"], "30-share.png") });
  expect(existsSync(file)).toBe(false);
  // A different folder typed: what's shown no longer stands.
  await page.locator("#share-repo").press("x");
  await expect(page.locator("#share-preview")).toHaveCount(0);
  await expect(page.locator("#share-write")).toBeDisabled();
  await page.locator("#share-repo").press("Backspace");
  await page.locator("#share-look").click();
  await page.locator("#share-write").click();
  await expect(page.locator("#wrote")).toContainText(file);
  expect(readFileSync(file, "utf8")).not.toContain("learned_from");

  // Offered on the other Home, and nothing is installed by looking.
  await open(page, bob);
  const row = page.locator('[data-shared="greenlight"]');
  await expect(row).toContainText("site");
  // In the narrowest windows its button is still in view.
  for (const width of [720, 861, 900]) {
    await page.setViewportSize({ width, height: 800 });
    const box = (await row.getByRole("button", { name: "Review" }).boundingBox())!;
    const table = (await page.locator("#shared-list .tbl").boundingBox())!;
    expect(box.x + box.width).toBeLessThanOrEqual(table.x + table.width);
  }
  await page.setViewportSize({ width: 1280, height: 720 });
  if (process.env["SHOTS"]) await page.screenshot({ path: join(process.env["SHOTS"], "31-shared-home.png") });
  await row.getByRole("button", { name: "Review" }).click();
  await expect(page.locator("#shared #permissions")).toContainText("Pre-approved");
  if (process.env["SHOTS"]) await page.screenshot({ path: join(process.env["SHOTS"], "32-look-over.png"), fullPage: true });
  expect(existsSync(join(bob, "tasklings/greenlight"))).toBe(false);
  // The file changed while they read it: not added.
  const written = readFileSync(file, "utf8");
  writeFileSync(file, written.replace("# A taskling", "# The taskling"));
  await page.locator("#shared-add").click();
  await expect(page.locator("#shared .note.bad")).toContainText("cancel, then review it again");
  writeFileSync(file, written);
  await page.locator("#shared-add").click();
  await expect(page.locator("#history")).toContainText(`Added from ${repo}`);

  // Changed in the repository, and by them: an update that says both.
  const t = rpc(bob, "taskling.get", { name: "greenlight" }).taskling;
  rpc(bob, "taskling.save", { name: "greenlight", taskling: { ...t, rules: [...(t.rules ?? []), { text: "Mine." }] } });
  const theirs = rpc(alice, "taskling.get", { name: "greenlight" }).taskling;
  rpc(alice, "taskling.save", { name: "greenlight", taskling: { ...theirs, steps: [...theirs.steps, "Say what changed."], tools: { ...theirs.tools, browser: { sites: ["example.com"], actions: "allow" } } } });
  const p = rpc(alice, "share.preview", { name: "greenlight", repo });
  rpc(alice, "share.write", { name: "greenlight", repo, text: p.text, replaces: p.replaces });
  await page.locator("#crumb-home").click();
  await row.getByRole("button", { name: "Review update" }).click();
  await expect(page.locator("#shared-edited")).toBeVisible();
  // The button comes after everything it agrees to.
  const under = (await page.locator("#shared-add").boundingBox())!.y;
  expect(under).toBeGreaterThan((await page.locator("#shared-changes").boundingBox())!.y);
  expect(under).toBeGreaterThan((await page.locator("#shared #permissions").boundingBox())!.y);
  // What it may newly do in their browser shows as plainly as its steps.
  await expect(page.locator("#shared-changes .a")).toHaveText(["+ Say what changed.", "+ Chrome on example.com", "+ clicks, typing and scripts in Chrome without asking"]);
  await expect(page.locator("#shared-changes .d")).toHaveText("- Mine.");
  if (process.env["SHOTS"]) await page.screenshot({ path: join(process.env["SHOTS"], "33-update.png") });
  await page.locator("#shared-add").click();
  await expect(page.getByText("Version 3")).toBeVisible();
  await page.locator("#crumb-home").click();
  await expect(page.locator(".lib")).toBeVisible();
  await expect(page.locator("#shared-list")).toHaveCount(0);
});
