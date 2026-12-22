// Teach on a taskling's page: a suggested change, shown as before and after,
// applied as a new version; a refused one explains itself.
import { expect, test } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BIN = join(import.meta.dirname, "../../target/debug/tasklings");
const SPEC = join(import.meta.dirname, "../../crates/tasklings-core/tests/compile/greenlight/in/taskling.toml");
const TRACE = join(import.meta.dirname, "../../crates/tasklings-core/tests/trace/fix-on-branch/trace.jsonl");
const SESSION = "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5";
const home = mkdtempSync(join(tmpdir(), "tl-"));
const stub = join(home, "stub");
// Skills export into $HOME: never the real one.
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

test("a suggested change is shown, applied, or refused", async ({ page }) => {
  mkdirSync(join(home, "tasklings/greenlight"), { recursive: true });
  copyFileSync(SPEC, join(home, "tasklings/greenlight/taskling.toml"));
  mkdirSync(join(home, "traces"), { recursive: true });
  copyFileSync(TRACE, join(home, `traces/${SESSION}.jsonl`));
  writeFileSync(stub, "#!/bin/sh\nexec cat\n");
  chmodSync(stub, 0o755);
  tasklings("rpc", "daemon.status");
  let t = JSON.parse(tasklings("rpc", "taskling.get", JSON.stringify({ name: "greenlight" }))).taskling;
  // The recipe as the pass returns it, changed by `edit`.
  const reply = (edit: (d: Record<string, any>) => void): string => {
    // A copy each time: an edit mustn't change the next reply.
    const t2 = structuredClone(t);
    const d: Record<string, any> = {
      name: t2.name,
      description: t2.description,
      done_when: t2.done_when,
      steps: t2.steps.map((text: string) => ({ text, turns: [] })),
      inputs: t2.inputs ?? [],
      rules: (t2.rules ?? []).map((r: { text: string }) => ({ text: r.text, turn: null })),
      checkpoints: t2.checkpoints ?? [],
      publish: t2.publish ?? "pr",
      never: t2.never,
      left_out: [],
      assumed: t2.assumed ?? [],
    };
    edit(d);
    return JSON.stringify({ type: "result", subtype: "success", is_error: false, result: "", structured_output: d });
  };
  const answer = (json: string) => {
    writeFileSync(join(home, "reply.json"), json);
    writeFileSync(stub, `#!/bin/sh\ncat > /dev/null\ncat '${join(home, "reply.json")}'\n`);
  };

  answer(reply((d) => d.rules.push({ text: "Run the tests twice before pushing.", turn: 1 })));
  tasklings("rpc", "teach.start", JSON.stringify({ name: "greenlight", session: SESSION }));
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator('.session.taskling[data-name="greenlight"]').click();
  const suggestion = page.locator(".suggestion");
  await expect(suggestion).toContainText("Suggested change");
  // It says which session it came from.
  await expect(suggestion).toContainText("From your corrections in “");
  await expect(suggestion.locator("pre.diff .a")).toHaveText("+ Run the tests twice before pushing.");
  await suggestion.getByRole("button", { name: "Apply" }).click();
  await expect(page.getByText("Version 2")).toBeVisible();
  await expect(page.locator(".suggestion")).toHaveCount(0);
  await expect(page.locator(".detail")).toContainText("Run the tests twice before pushing.");

  // One that would drop a `never` pattern is refused, with why.
  answer(reply((d) => d.never.commands.splice(0, 1)));
  tasklings("rpc", "teach.start", JSON.stringify({ name: "greenlight", session: SESSION }));
  await expect(page.locator(".suggestion")).toContainText("Not suggested, because it would drop the never rule");
  await page.locator(".suggestion").getByRole("button", { name: "Dismiss" }).click();
  await expect(page.locator(".suggestion")).toHaveCount(0);

  // Picked from a session; it only swaps two steps, and the swap shows.
  t = JSON.parse(tasklings("rpc", "taskling.get", JSON.stringify({ name: "greenlight" }))).taskling;
  answer(reply((d) => ([d.steps[0], d.steps[1]] = [d.steps[1], d.steps[0]])));
  await page.locator("#more summary").click();
  await page.locator("#teach-from").click();
  await page.locator(`[data-teach-session="${SESSION}"]`).click();
  const swapped = page.locator(".suggestion");
  await expect(swapped).toContainText("Suggested change");
  await expect(swapped.locator("pre.diff .d")).toHaveCount(1);
  await expect(swapped.locator("pre.diff .a")).toHaveCount(1);
  // The old line comes before the new one, as in any diff.
  await expect(swapped.locator("pre.diff .a, pre.diff .d").first()).toHaveClass("d");
});
