// A taskling that works in a folder, in a real browser: started from its
// page with a folder instead of a repository, its card shows the agent's
// reply and the files in the run's own folder, Done finishes it, and
// removing the run leaves the user's files. The agent is played by the test:
// it writes in the run's folder and its hooks' lines go in the trace.
import { expect, test } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { appendFileSync, chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BIN = join(import.meta.dirname, "../../target/debug/tasklings");
const SPEC = join(import.meta.dirname, "../../crates/tasklings-core/tests/compile/greenlight/in/taskling.toml");
// Outside any git repository, like a folder of notes.
const home = realpathSync(mkdtempSync(join(tmpdir(), "tl-folder-")));
const walks = join(home, "Walks");
const env = {
  ...process.env,
  HOME: home,
  TASKLINGS_HOME: join(home, ".tasklings"),
  CODEX_HOME: join(home, ".codex"),
  CLAUDE_CONFIG_DIR: join(home, ".claude"),
  TASKLINGS_CLAUDE_BIN: join(home, "stub"),
};

function tasklings(...args: string[]): string {
  return execFileSync(BIN, args, { env, encoding: "utf8" });
}

/** Hook lines for the run's session, as Claude Code's hooks write them. */
function traced(session: string, events: object[]): void {
  const lines = events.map((event, i) => JSON.stringify({ v: 1, ts_ms: Date.now() + i, event: { session_id: session, ...event } }) + "\n");
  appendFileSync(join(env.TASKLINGS_HOME, "traces", `${session}.jsonl`), lines.join(""));
}

test.beforeAll(() => {
  writeFileSync(join(home, "stub"), "#!/bin/sh\nexec cat\n");
  chmodSync(join(home, "stub"), 0o755);
  mkdirSync(join(env.TASKLINGS_HOME, "tasklings/walk"), { recursive: true });
  const spec = readFileSync(SPEC, "utf8").replace('name = "greenlight"', 'name = "walk"').replace("format = 1\n", 'format = 1\nplace = "folder"\n');
  writeFileSync(join(env.TASKLINGS_HOME, "tasklings/walk/taskling.toml"), spec);
  mkdirSync(walks);
  writeFileSync(join(walks, "notes.md"), "mine\n");
});

test.afterAll(() => {
  tasklings("stop");
  try {
    execFileSync("tmux", ["-S", join(env.TASKLINGS_HOME, "tmux.sock"), "kill-server"]);
  } catch {
    // no server left
  }
});

test("a folder run shows what it wrote and said, and leaves the user's files", async ({ page }) => {
  tasklings("rpc", "daemon.status");
  const { port, token } = JSON.parse(readFileSync(join(env.TASKLINGS_HOME, "daemon.json"), "utf8"));
  // A terminal that connects only when told to, and the rows it was given.
  let letTerminalConnect = () => {};
  const connect = new Promise<void>((done) => (letTerminalConnect = done));
  const sizes: number[] = [];
  await page.routeWebSocket(/\/pty\//, async (ws) => {
    await connect;
    const server = ws.connectToServer();
    ws.onMessage((message) => {
      if (typeof message === "string") {
        const sent = JSON.parse(message);
        sizes.push(sent.rows ?? sent.resize[1]);
      }
      server.send(message);
    });
  });
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);

  await page.locator('.session.taskling[data-name="walk"]').click();
  // Nothing about publishing.
  await expect(page.locator("#may summary")).toContainText("New folder each run");
  await expect(page.locator("#permissions")).toBeHidden();
  await page.locator("#may summary").click();
  await expect(page.locator("#permissions")).toContainText("Changing files anywhere else asks first.");
  // A run's agent is refused these, never asked about them.
  await expect(page.locator("#permissions tr").filter({ hasText: "Asks first" }).last()).not.toContainText(/git push|gh pr create/);
  await expect(page.locator("#permissions")).not.toContainText("Publishes");
  // On its own: a schedule in a folder Claude Code trusts; no CI, no branch.
  await page.locator("#automate").click();
  await expect(page.locator("#plan-folder")).toBeVisible();
  await expect(page.getByText("Pick a folder Claude Code already trusts")).toBeVisible();
  await expect(page.locator('input[data-on="ci"]')).toHaveCount(0);
  await expect(page.locator('input[data-on="once"]')).toBeVisible();
  await expect(page.locator("#plan-repo")).toHaveCount(0);
  await expect(page.locator("#plan-base")).toHaveCount(0);
  await expect(page.locator("#permissions")).toContainText("Changing files anywhere else is refused.");
  await page.getByRole("button", { name: "Cancel" }).click();

  // A folder, not a repository and branch.
  await page.locator("#run").click();
  await expect(page.locator("#run-repo")).toHaveCount(0);
  await expect(page.locator("#run-base")).toHaveCount(0);
  await page.locator("#run-folder").fill(walks);
  await page.locator("#run-note").fill("I'm free after 3 today.");
  await page.locator("#start-run").click();
  await expect(page.locator(".bar h1")).toHaveText("walk");
  await expect(page.locator(".bar .meta")).toHaveText(/^walk-20\d\d-/);
  await expect(page.locator("#terminal")).toBeVisible();
  const [run] = JSON.parse(tasklings("rpc", "run.list")).runs;
  expect(run.folder.folder).toBe(walks);
  // The note goes with the run, after the recipe in its prompt.
  expect(run.note).toBe("I'm free after 3 today.");

  const card = page.locator("#result");
  // The card follows the agent: its note once the turn starts, and the
  // reply when that same turn finishes.
  await expect(card).toContainText("Nothing written yet");
  writeFileSync(join(run.folder.output, "walk.md"), "# Walk\n\n- Leave at **4:00 pm**.\n- <b>Dry</b>\n");
  traced(run.session, [{ hook_event_name: "UserPromptSubmit", prompt_id: "p1", prompt: "Run walk" }]);
  await expect(card.locator(".files li")).toHaveText(["walk.md"]);
  await expect(card).toContainText("No reply yet.");
  // The card took some of the terminal's height before it had connected.
  letTerminalConnect();
  await expect.poll(() => sizes.length).toBeGreaterThan(0);
  await expect.poll(async () => sizes.at(-1) === (await page.locator(".xterm-rows > div").count())).toBe(true);
  traced(run.session, [
    { hook_event_name: "Stop", prompt_id: "p1", last_assistant_message: "Leave at 4:00 pm. No backup today.\n\n**File:** `walk.md`\n\n| Hour | Rain |\n|---|---:|\n| 4 pm | `0%` |\n| 5 pm |\n\n```\n# not a heading\n```\n\nAlso [`notes.md`](~/my notes/notes.md), not [this](javascript:x).\n\n[back in](" + `http://127.0.0.1:${new URL(page.url()).port}/x` + ") [" + "[".repeat(50000) },
  ]);
  // The file it made opens by itself, with the reply beside it.
  const said = card.locator(".reply");
  await expect(card.locator(".file h4")).toHaveText("Walk");
  await expect(card.locator(".file li")).toHaveText(["Leave at 4:00 pm.", "<b>Dry</b>"]);
  await expect(card.locator(".file b")).toHaveCount(0);
  // Markdown reads as it's meant: marks become elements, never HTML.
  await expect(said.locator(".prose p").first()).toHaveText("Leave at 4:00 pm. No backup today.");
  await expect(said.locator(".prose p").nth(1)).toHaveText("File: walk.md");
  await expect(said.locator(".prose pre")).toHaveText("# not a heading");
  // A table is a table, its short row padded.
  await expect(said.locator(".prose th")).toHaveText(["Hour", "Rain"]);
  await expect(said.locator(".prose td")).toHaveText(["4 pm", "0%", "5 pm", ""]);
  await expect(said.locator(".prose td code")).toHaveText("0%");
  await expect(said.locator(".prose th.r")).toHaveText("Rain");
  await expect(said.locator(".prose h4")).toHaveCount(0);
  // A link back into the app stays text.
  await expect(said.locator(".prose a")).toHaveCount(0);
  await expect(said.locator(".prose strong")).toHaveText("File:");
  // A link to a file on this Mac is its name: the page can't open it.
  await expect(said.locator(".prose p code")).toHaveText(["walk.md", "notes.md"]);
  await expect(said.locator(".prose p code").nth(1)).toHaveAttribute("title", "~/my notes/notes.md");
  await expect(said.locator(".prose p").nth(2)).toHaveText("Also notes.md, not [this](javascript:x).");
  await expect(card.locator(".files li")).toHaveText(["walk.md"]);
  // The whole path is one click away.
  await card.locator(".where summary").click();
  await expect(card.locator(".where p")).toHaveText(run.folder.output);
  // A correction changes the file: what's open follows, and so does the
  // user's own choice of file.
  writeFileSync(join(run.folder.output, "walk.md"), "# Walk\n\n- Leave at **5:00 pm**.\n");
  writeFileSync(join(run.folder.output, "data.json"), '{"rain":0}\n');
  traced(run.session, [
    { hook_event_name: "UserPromptSubmit", prompt_id: "p2", prompt: "Make it 5" },
    { hook_event_name: "Stop", prompt_id: "p2", last_assistant_message: "**Check first**\n\n- Sunset is at 4:44 pm.\n\nNow at 5:00 pm. `data.json` has the hours, `walk.md` the plan." },
  ]);
  await expect(said.locator("li")).toHaveText("Sunset is at 4:44 pm.");
  await expect(card.locator(".file li")).toHaveText("Leave at 5:00 pm.");
  if (process.env.SHOTS) await page.screenshot({ path: join(process.env.SHOTS, "23-result.png") });
  // In a narrow window the reply goes under the file, not over it, even when
  // the two don't fit.
  await page.setViewportSize({ width: 640, height: 240 });
  await expect.poll(async () => {
    const [made, reply] = [await card.locator(".file .prose").boundingBox(), await said.boundingBox()];
    return reply!.y >= made!.y + made!.height;
  }).toBe(true);
  await page.setViewportSize({ width: 1280, height: 720 });
  await card.getByRole("button", { name: "data.json" }).click();
  await expect(card.locator(".file pre")).toHaveText('{"rain":0}\n');
  writeFileSync(join(run.folder.output, "data.json"), '{"rain":1}\n');
  traced(run.session, [
    { hook_event_name: "UserPromptSubmit", prompt_id: "p3", prompt: "It rains" },
    { hook_event_name: "Stop", prompt_id: "p3", last_assistant_message: "Changed it in `walk.md` too." },
  ]);
  await expect(card.locator(".file pre")).toHaveText('{"rain":1}\n');
  await expect(said.locator("p").first()).toHaveText("Changed it in walk.md too.");

  // Done finishes it; removing it keeps every file.
  await page.locator("#done-run").click();
  await page.locator("#done-yes").click();
  await expect(page.locator("#notice")).toContainText(`Output is in ${run.folder.output}`);
  await expect(said.locator("p").first()).toHaveText("Changed it in walk.md too.");
  // What the user had to say is offered back as a change to the recipe.
  await expect(page.locator("#teach-offer li")).toHaveText(["“Make it 5”", "“It rains”"]);
  if (process.env.SHOTS) await page.screenshot({ path: join(process.env.SHOTS, "24-result-ended.png") });
  await page.locator("#remove-run").click();
  expect(JSON.parse(tasklings("rpc", "run.list")).runs).toEqual([]);
  expect(readFileSync(join(walks, "notes.md"), "utf8")).toBe("mine\n");
  expect(existsSync(join(run.folder.output, "walk.md"))).toBe(true);

  // Its page says it was done, not unpublished.
  await page.locator('.session.taskling[data-name="walk"]').click();
  await expect(page.locator("#runs tbody tr")).toContainText("Done");
  // Its runs come before its recipe; more than a handful wait to be asked for.
  const headings = await page.locator(".detail section h2").allTextContents();
  expect(headings.findIndex((t) => t.startsWith("Runs"))).toBe(0);
  await expect(page.locator("#runs tbody tr")).toHaveCount(1);
  const ledger = join(env.TASKLINGS_HOME, "tasklings/walk/runs.jsonl");
  const line = JSON.parse(readFileSync(ledger, "utf8").trim());
  for (let i = 0; i < 6; i++) appendFileSync(ledger, JSON.stringify({ ...line, id: `0000000${i}` }) + "\n");
  await page.locator("#crumb-home").click();
  await page.locator('.session.taskling[data-name="walk"]').click();
  await expect(page.locator("#runs tbody tr")).toHaveCount(5);
  await page.locator("#runs-all").click();
  await expect(page.locator("#runs tbody tr")).toHaveCount(7);
});

test("inside the desktop app, a run that ends on its own says so once", async ({ page }) => {
  // Its own daemon clock, so the schedule comes due: 2026-11-16, a Monday, is day 20773.
  const clock = join(home, "clock");
  const at = (minute: number) => writeFileSync(clock, `20773 ${minute}`);
  at(8 * 60 + 58);
  tasklings("stop");
  Object.assign(env, { TASKLINGS_CLOCK_FILE: clock });
  mkdirSync(env.CLAUDE_CONFIG_DIR, { recursive: true });
  writeFileSync(join(env.CLAUDE_CONFIG_DIR, ".claude.json"), JSON.stringify({ projects: { [walks]: { hasTrustDialogAccepted: true } } }));
  const { digest } = JSON.parse(tasklings("rpc", "taskling.get", JSON.stringify({ name: "walk" })));
  const automation = { version: 1, digest, folder: walks, force: true, when: { schedule: { at: "09:00", days: ["mon"] } } };
  tasklings("rpc", "automation.set", JSON.stringify({ name: "walk", automation }));

  const { port, token } = JSON.parse(readFileSync(join(env.TASKLINGS_HOME, "daemon.json"), "utf8"));
  await page.addInitScript(() => {
    const asked: [string, unknown][] = [];
    (window as unknown as { asked: typeof asked }).asked = asked;
    (window as unknown as { __TAURI__: object }).__TAURI__ = {
      core: { invoke: async (command: string, args?: unknown) => void asked.push([command, args]) },
    };
  });
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await expect(page.locator('.session.taskling[data-name="walk"]')).toBeVisible();
  const asked = async (what: string) =>
    (await page.evaluate(() => (window as unknown as { asked: [string, unknown][] }).asked)).filter(([c]) => c === what).map(([, args]) => args);

  at(9 * 60);
  const runs = () => JSON.parse(tasklings("rpc", "run.list")).runs;
  await expect.poll(() => runs()[0]?.status).toBe("running");
  traced(runs()[0].session, [
    { hook_event_name: "UserPromptSubmit", prompt_id: "p1", prompt: "Run walk" },
    { hook_event_name: "Stop", prompt_id: "p1", last_assistant_message: "Leave at 4:00 pm." },
  ]);
  expect(await asked("notify")).toEqual([]);
  at(9 * 60 + 1);
  await expect.poll(() => asked("notify")).toEqual([{ title: "walk finished", body: "See its output in Tasklings." }]);
  // News, not something waiting: the Dock badge doesn't count it.
  expect((await asked("attention")).pop()).toEqual({ count: 0 });
  // Marking it done sends the run again; it isn't news twice.
  tasklings("rpc", "run.done", JSON.stringify({ id: runs()[0].id }));
  await expect(page.locator(".session .dot")).toHaveCount(0);
  expect(await asked("notify")).toHaveLength(1);
});
