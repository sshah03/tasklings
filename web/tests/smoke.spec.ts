// A real browser against a real daemon, tmux and a stub `claude` that echoes.
import { expect, test } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { chmodSync, existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BIN = join(import.meta.dirname, "../../target/debug/tasklings");
const home = mkdtempSync(join(tmpdir(), "tl-"));
// HOME too: the daemon's tool check runs `codex --version`, which writes in it.
const env = { ...process.env, HOME: home, TASKLINGS_HOME: home, CODEX_HOME: join(home, ".codex"), CLAUDE_CONFIG_DIR: join(home, ".claude"), TASKLINGS_CLAUDE_BIN: join(home, "stub") };

function tasklings(...args: string[]): string {
  return execFileSync(BIN, args, { env, encoding: "utf8" });
}

test.beforeAll(() => {
  writeFileSync(join(home, "stub"), "#!/bin/sh\nexec cat\n");
  chmodSync(join(home, "stub"), 0o755);
});

test.afterAll(() => {
  tasklings("stop");
  try {
    execFileSync("tmux", ["-S", join(home, "tmux.sock"), "kill-server"]);
  } catch {
    // no server left
  }
});

test("the sidebar lists a terminal, and typing reaches it", async ({ page }) => {
  tasklings("rpc", "session.open", JSON.stringify({ cwd: home }));
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));

  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  // The token leaves the URL as soon as the page has it.
  await expect(page).toHaveURL(`http://127.0.0.1:${port}/`);

  const session = page.locator(".session");
  await expect(session).toHaveCount(1);
  await session.click();
  await expect(session).toHaveAttribute("aria-current", "true");

  await page.locator(".xterm").click();
  await page.keyboard.type("hello-from-playwright");
  await page.keyboard.press("Enter");
  await expect(page.locator(".xterm-rows")).toContainText("hello-from-playwright");
});

test("the wheel scrolls a terminal's history, not the prompt's", async ({ page }) => {
  // The terminal the test above opened.
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator(".session").click();
  const term = page.locator(".xterm");
  await term.click();
  for (let i = 0; i < 60; i++) await page.keyboard.type(`line-${i}\n`);
  await expect(page.locator(".xterm-rows")).toContainText("line-59");
  const tmux = (...args: string[]) => execFileSync("tmux", ["-S", join(home, "tmux.sock"), ...args], { encoding: "utf8" });
  await term.hover();
  for (let i = 0; i < 5; i++) await page.mouse.wheel(0, -200);
  // tmux scrolled back through its history; `cat` got no ↑ to echo.
  await expect.poll(() => tmux("list-panes", "-a", "-F", "#{pane_in_mode}")).toContain("1");
  await expect(page.locator(".xterm-rows")).not.toContainText("line-59");
  await page.keyboard.press("q");
  await expect.poll(() => tmux("list-panes", "-a", "-F", "#{pane_in_mode}")).not.toContain("1");
  for (const pane of tmux("list-panes", "-a", "-F", "#{pane_id}").trim().split("\n")) {
    expect(tmux("capture-pane", "-p", "-S", "-", "-t", pane)).not.toContain("^[[A");
  }
});

test("after /clear the terminal stays attached under its new session", async ({ page }) => {
  const { id: term } = JSON.parse(tasklings("rpc", "session.open", JSON.stringify({ cwd: home })));
  await expect.poll(() => existsSync(join(home, "traces", `${term}.jsonl`))).toBe(true);
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator(`.session[data-id="${term}"]`).click();
  await expect(page.locator(".xterm")).toBeVisible();
  await page.locator("#terminal").evaluate((e) => e.setAttribute("data-mark", "first"));

  // /clear: Claude starts a new session ID in the same terminal.
  const next = "5d0c3f1e-2b4a-4c6d-8e9f-0a1b2c3d4e5f";
  execFileSync(BIN, ["hook", "trace"], {
    env: { ...env, TASKLINGS_TERM: term },
    input: JSON.stringify({ session_id: next, hook_event_name: "UserPromptSubmit", prompt_id: "p1", prompt: "After the clear" }),
  });
  const row = page.locator(`.session[data-id="${next}"]`);
  await expect(row).toHaveAttribute("aria-current", "true");
  await expect(page.locator(".bar h1")).toHaveText("After the clear");
  // The same terminal element, never torn down and re-attached.
  await expect(page.locator("#terminal")).toHaveAttribute("data-mark", "first");
});

test("a terminal closes from its row, and an ended one comes off the list", async ({ page }) => {
  const { id } = JSON.parse(tasklings("rpc", "session.open", JSON.stringify({ cwd: home })));
  await expect.poll(() => existsSync(join(home, "traces", `${id}.jsonl`))).toBe(true);
  const hook = (event: object) => execFileSync(BIN, ["hook", "trace"], { env: { ...env, TASKLINGS_TERM: id }, input: JSON.stringify({ session_id: id, prompt_id: "p1", ...event }) });
  hook({ hook_event_name: "UserPromptSubmit", prompt: "Tidy the list" });
  hook({ hook_event_name: "Stop", last_assistant_message: "Done." });
  // An open terminal can't come off the list: close it first.
  expect(() => tasklings("rpc", "session.remove", JSON.stringify({ id }))).toThrow(/still open/);
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);

  // Its × asks first; Keep leaves it open.
  const row = page.locator(`.srow:has(.session[data-id="${id}"])`);
  await row.hover();
  await row.getByRole("button", { name: "Close Tidy the list" }).click();
  await expect(page.getByRole("alertdialog", { name: "Close terminal" })).toContainText("Claude Code stops");
  await page.getByRole("button", { name: "Keep" }).click();
  await expect(page.locator(`.session[data-id="${id}"]`)).not.toHaveClass(/ended/);
  await row.hover();
  await row.getByRole("button", { name: "Close Tidy the list" }).click();
  await page.locator("#confirm-close").click();
  // Closed, it moves to Recent.
  const recent = page.locator("nav section", { has: page.locator("h2", { hasText: "Recent" }) });
  await expect(recent.locator(`.session[data-id="${id}"]`)).toBeVisible();

  // An ended one comes off at once; only Tasklings' own trace goes.
  await row.hover();
  await row.getByRole("button", { name: "Remove Tidy the list from the list" }).click();
  await expect(page.locator(`.session[data-id="${id}"]`)).toHaveCount(0);
  expect(existsSync(join(home, "traces", `${id}.jsonl`))).toBe(false);
  await expect(page.locator("#status-msg")).toHaveText("Removed Tidy the list");
});

test("the sidebar's + starts a terminal in a folder, and says why it can't", async ({ page }) => {
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await expect(page.locator(".session").first()).toBeVisible();
  const before = await page.locator(".session").count();
  await page.locator("#new-term").click();
  await page.locator("#new-term-cwd").fill(join(home, "no-such-folder"));
  await page.locator("#new-term-cwd").press("Enter");
  await expect(page.locator(".newterm + .note.bad")).toBeVisible();
  await page.locator("#new-term-cwd").fill(home);
  await page.locator("#new-term-open").click();
  await expect(page.locator(".session")).toHaveCount(before + 1);
  await expect(page.locator("#new-term-cwd")).toHaveCount(0);
  await expect(page.locator('.session[aria-current="true"]')).toBeVisible();
  await expect(page.locator(".xterm")).toBeVisible();
  // Two terminals of the same name each say their folder.
  await expect(page.locator(".session .where").first()).toBeVisible();
  // Home is always one click away, and says when it's where you are.
  await page.locator("#sidebar-home").click();
  await expect(page.locator("#sidebar-home")).toHaveAttribute("aria-current", "true");
  await expect(page.locator(".bar h1")).toHaveText("Tasklings");
});

test("a terminal waiting at a permission prompt says so", async ({ page }) => {
  // A second terminal whose stub stops at a permission prompt.
  writeFileSync(
    join(home, "stub"),
    `#!/bin/sh
while [ $# -gt 0 ]; do [ "$1" = "--session-id" ] && id=$2; shift; done
hook() { printf '%s' "$1" | "$TASKLINGS_HOME/bin/tasklings" hook trace; }
hook "{\\"session_id\\":\\"$id\\",\\"hook_event_name\\":\\"UserPromptSubmit\\",\\"prompt_id\\":\\"p1\\",\\"prompt\\":\\"Deploy it\\"}"
hook "{\\"session_id\\":\\"$id\\",\\"hook_event_name\\":\\"PreToolUse\\",\\"prompt_id\\":\\"p1\\",\\"tool_name\\":\\"Bash\\",\\"tool_use_id\\":\\"t1\\",\\"tool_input\\":{\\"command\\":\\"make deploy\\"}}"
hook "{\\"session_id\\":\\"$id\\",\\"hook_event_name\\":\\"PermissionRequest\\",\\"prompt_id\\":\\"p1\\",\\"tool_name\\":\\"Bash\\",\\"tool_input\\":{\\"command\\":\\"make deploy\\"}}"
exec cat
`,
  );
  tasklings("rpc", "session.open", JSON.stringify({ cwd: home }));
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  const waiting = page.locator(".session", { hasText: "Deploy it" });
  await expect(waiting.locator(".dot.wait")).toHaveAttribute("aria-label", "Waiting for you · Bash");
});

test("without a token the page says how to open it", async ({ page }) => {
  tasklings("rpc", "daemon.status");
  const { port } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/`);
  await expect(page.locator("#notice")).toContainText("tasklings open");
});

// After the permission-prompt test: its stub stops at a prompt.
test("inside the desktop app, a terminal that starts waiting notifies once and badges the Dock", async ({ page }) => {
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.addInitScript(() => {
    const asked: [string, unknown][] = [];
    (window as unknown as { asked: typeof asked }).asked = asked;
    (window as unknown as { __TAURI__: object }).__TAURI__ = {
      core: { invoke: async (command: string, args?: unknown) => void asked.push([command, args]) },
    };
  });
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await expect(page.locator(".session .dot.wait")).toHaveCount(1);
  const asked = () => page.evaluate(() => (window as unknown as { asked: [string, Record<string, unknown>][] }).asked);
  // Already waiting when the page opened: counted, not announced.
  await expect.poll(async () => (await asked()).filter(([c]) => c === "attention").pop()?.[1]).toEqual({ count: 1 });
  expect((await asked()).filter(([c]) => c === "notify")).toEqual([]);

  // A new terminal stops at a prompt: one notification, and the badge counts it.
  tasklings("rpc", "session.open", JSON.stringify({ cwd: home }));
  await expect(page.locator(".session .dot.wait")).toHaveCount(2);
  await expect.poll(async () => (await asked()).filter(([c]) => c === "notify")).toEqual([
    // Generic: a notification can show on the lock screen.
    ["notify", { title: "Claude is waiting for you", body: "A terminal in Tasklings needs an answer." }],
  ]);
  await expect.poll(async () => (await asked()).filter(([c]) => c === "attention").pop()?.[1]).toEqual({ count: 2 });
});

test("inside the desktop app, quitting offers to close the open terminals, which outlive the app", async ({ page }) => {
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.addInitScript(() => {
    const asked: [string, unknown][] = [];
    (window as unknown as { asked: typeof asked }).asked = asked;
    (window as unknown as { __TAURI__: object }).__TAURI__ = {
      core: { invoke: async (command: string, args?: unknown) => void asked.push([command, args]) },
    };
  });
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await expect(page.locator(".session").first()).toBeVisible();
  const live = () => JSON.parse(tasklings("rpc", "session.list", "{}")).sessions.filter((s: { live: boolean }) => s.live).length;
  const n = live();
  expect(n).toBeGreaterThan(1);
  const quits = async () =>
    (await page.evaluate(() => (window as unknown as { asked: [string, unknown][] }).asked)).filter(([c]) => c === "quit");
  const quit = () => page.evaluate(() => (window as unknown as { tasklingsQuit: () => void }).tasklingsQuit());

  // Cancel tells the shell to stay open.
  await quit();
  await expect(page.locator("#quit")).toContainText(`${n} terminals are still open`);
  await page.locator("#quit-cancel").click();
  await expect(page.locator("#quit")).toHaveCount(0);
  expect(await quits()).toEqual([["quit", { go: false }]]);

  // Close them and quit: every terminal is closed, then the shell quits.
  await quit();
  await page.locator("#quit-close").click();
  await expect.poll(async () => (await quits()).length).toBe(2);
  expect((await quits())[1]).toEqual(["quit", { go: true }]);
  expect(live()).toBe(0);

  // Nothing open (a fresh page, so its list is current): it quits without asking.
  await page.goto("about:blank");
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await expect(page.locator(".session").first()).toBeVisible();
  await quit();
  await expect.poll(quits).toEqual([["quit", { go: true }]]);
  await expect(page.locator("#quit")).toHaveCount(0);
});

// Last in this file: it stops the daemon.
test("inside the desktop app, a lost daemon is found again by the shell", async ({ page }) => {
  tasklings("rpc", "daemon.status");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  // Stands in for the shell's `__TAURI__`, recording what the page asks.
  await page.addInitScript(() => {
    const asked: string[] = [];
    (window as unknown as { asked: string[] }).asked = asked;
    (window as unknown as { __TAURI__: object }).__TAURI__ = {
      core: { invoke: async (command: string) => void asked.push(command) },
    };
  });
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await expect(page.locator("nav h2").first()).toBeVisible();
  tasklings("stop");
  await expect(page.locator("#notice")).toHaveText("Tasklings restarted. Reconnecting…");
  // The badge is set at load; then, losing the daemon, the page asks the shell.
  expect(await page.evaluate(() => (window as unknown as { asked: string[] }).asked)).toEqual(["attention", "reconnect"]);
});
