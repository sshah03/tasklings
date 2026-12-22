// Home (a fresh home, then with a library), ⌘K and Settings.
import { expect, test } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BIN = join(import.meta.dirname, "../../target/debug/tasklings");
const SPEC = join(import.meta.dirname, "../../crates/tasklings-core/tests/compile/greenlight/in/taskling.toml");
const home = mkdtempSync(join(tmpdir(), "tl-"));
const stub = join(home, "stub");
// A `codex` that answers as the recorded app-server did: first on PATH for
// every test here, so the daemon never starts a real one.
const CODEX = join(import.meta.dirname, "../../fixtures/codex-0.166.0/app-server");
mkdirSync(join(home, "bin"));
writeFileSync(
  join(home, "bin/codex"),
  `#!/bin/sh
[ "$1" = --version ] && { echo "codex-cli 0.166.0"; exit 0; }
[ "$1" = app-server ] || exit 2
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"id":\\([0-9]*\\),.*/\\1/p')
  case "$line" in
    *'"method":"initialize"'*) file=initialize.json ;;
    *'"method":"thread/list"'*) file=thread-list.json ;;
    *'"method":"thread/turns/list"'*) file=turns-list.json ;;
    *) continue ;;
  esac
  sed "s/^{\\"id\\":[0-9]*/{\\"id\\":$id/" '${CODEX}'/$file
done
`,
);
chmodSync(join(home, "bin/codex"), 0o755);
// Skills export into $HOME: never the real one.
const env = { ...process.env, PATH: `${join(home, "bin")}:${process.env.PATH}`, HOME: home, TASKLINGS_HOME: home, CODEX_HOME: join(home, ".codex"), CLAUDE_CONFIG_DIR: join(home, ".claude"), TASKLINGS_CLAUDE_BIN: stub };

function tasklings(...args: string[]): string {
  return execFileSync(BIN, args, { env, encoding: "utf8" });
}

/** Each test can run alone: a stub `claude` and a running daemon. */
function ready(): void {
  if (!existsSync(stub)) {
    writeFileSync(stub, '#!/bin/sh\n[ "$1" = --version ] && { echo "9.9.9 (Claude Code)"; exit 0; }\nexec cat\n');
    chmodSync(stub, 0o755);
  }
  tasklings("rpc", "daemon.status");
}

test.afterAll(() => {
  tasklings("stop");
  try {
    execFileSync("tmux", ["-S", join(home, "tmux.sock"), "kill-server"]);
  } catch {
    // no server left
  }
});

test("a fresh home says what's missing and opens a terminal", async ({ page }) => {
  // A `claude` that answers nothing to --version: reported missing.
  writeFileSync(stub, "#!/bin/sh\nexec cat\n");
  chmodSync(stub, 0o755);
  tasklings("rpc", "daemon.status");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);

  await expect(page.locator(".bar h1")).toHaveText("Tasklings");
  await expect(page.locator(".detail")).toContainText("No tasklings yet");
  const tools = page.locator("#tools");
  await expect(tools).toHaveClass(/urgent/);
  await expect(tools.locator("tr", { hasText: "claude" })).toContainText("Missing");
  // Only what blocks is listed; the tools that are fine fold away.
  await expect(tools.locator("tbody").first().locator("tr")).toHaveCount(1);
  await expect(tools.locator("details.fine summary")).toContainText("other tools");
  // No terminal without claude: the button says why instead of failing.
  await expect(page.locator("#home-open")).toBeDisabled();
  await expect(tools).toContainText("Install Claude Code.");

  // Installed meanwhile: Check again finds it.
  writeFileSync(stub, '#!/bin/sh\n[ "$1" = --version ] && { echo "9.9.9 (Claude Code)"; exit 0; }\nexec cat\n');
  await page.locator("#check-again").click();
  await expect(tools.locator("tr", { hasText: "claude" })).toContainText("9.9.9 (Claude Code)");
  await expect(tools).not.toHaveClass(/urgent/);
  await expect(page.locator("#home-open")).toBeEnabled();

  // A folder that isn't there says so; a real one opens a terminal.
  await page.locator("#home-cwd").fill(join(home, "nope"));
  await page.locator("#home-open").click();
  await expect(page.getByRole("alert")).toContainText("There's no folder at");
  await page.locator("#home-cwd").fill(home);
  await page.locator("#home-cwd").press("Enter");
  await expect(page.locator(".session")).toHaveCount(1);
  await expect(page.locator(".xterm")).toBeVisible();
  await expect(page.locator("#status-msg")).toContainText("Opened Claude Code in");
});

test("with a library, Home lists it; ⌘K finds things; Settings sticks", async ({ page }) => {
  ready();
  mkdirSync(join(home, "tasklings/greenlight"), { recursive: true });
  copyFileSync(SPEC, join(home, "tasklings/greenlight/taskling.toml"));
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator("#go-home").click();
  const row = page.locator('tr[data-name="greenlight"]');
  await expect(row).toContainText("Never");
  // A row's Run opens the Run form.
  await row.hover();
  await row.getByRole("button", { name: "Run" }).click();
  await expect(page.locator("#run-repo")).toBeVisible();
  await page.locator("#crumb-home").click();
  await expect(page.locator(".bar h1")).toHaveText("Tasklings");

  // ⌘K: type, Enter.
  await page.keyboard.press("ControlOrMeta+k");
  await expect(page.locator("#palette")).toBeVisible();
  await page.locator("#palette-input").fill("greenl");
  await expect(page.locator("#palette-list li").first()).toContainText("greenlight");
  // A screen reader hears the highlighted option: the field points at it.
  await expect(page.locator("#palette-input")).toHaveAttribute("aria-activedescendant", "palette-option-0");
  if ((await page.locator("#palette-list li[role=option]").count()) > 1) {
    await page.locator("#palette-input").press("ArrowDown");
    await expect(page.locator("#palette-input")).toHaveAttribute("aria-activedescendant", "palette-option-1");
    await page.locator("#palette-input").press("ArrowUp");
  }
  await page.keyboard.press("Enter");
  await expect(page.locator(".dhead h1")).toHaveText("greenlight");
  await expect(page.locator("#palette")).toBeHidden();

  // Settings: Dark and no mascots, kept by the daemon (a reload keeps them).
  await page.locator("#open-settings").click();
  await page.locator('#settings [data-theme="dark"]').click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await page.locator("#show-mascots").uncheck();
  await expect(page.locator("body")).toHaveClass(/no-mascots/);
  await page.locator("#close-settings").click();
  expect(readFileSync(join(home, "settings.toml"), "utf8")).toContain('theme = "dark"');
  const fresh = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${fresh.port}/#t=${fresh.token}`);
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await expect(page.locator("body")).toHaveClass(/no-mascots/);
});

test("Home chosen while the page still loads stays, with a terminal open", async ({ page }) => {
  ready();
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  // The last thing the page loads doesn't answer until told to.
  let answer = () => {};
  const told = new Promise<void>((done) => (answer = done));
  let asked: number | null = null;
  await page.routeWebSocket(/\/rpc$/, (ws) => {
    const server = ws.connectToServer();
    ws.onMessage((message) => {
      const call = JSON.parse(String(message));
      if (call.method === "hatch.list") asked ??= call.id;
      server.send(message);
    });
    server.onMessage(async (message) => {
      if (asked !== null && JSON.parse(String(message)).id === asked) await told;
      ws.send(message);
    });
  });
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await expect.poll(() => asked).not.toBeNull();
  // A new terminal draws the sidebar while the rest is still loading.
  tasklings("rpc", "session.open", JSON.stringify({ cwd: home }));
  await page.locator("#go-home").click();
  await expect(page.locator(".bar h1")).toHaveText("Tasklings");
  answer();
  // Home fills in once everything has loaded, and is still Home.
  await page.waitForTimeout(500);
  await expect(page.locator(".bar h1")).toHaveText("Tasklings");
  await expect(page.locator(".xterm")).toHaveCount(0);
  // A page nobody touched still opens on the terminal.
  const other = await page.context().newPage();
  await other.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await expect(other.locator(".xterm")).toBeVisible();
  await other.close();
});

test("a session from Claude Code's own history can be hatched from Home", async ({ page }) => {
  const id = "be9c6326-a49d-45c0-97e8-58b9fad03346";
  const project = join(home, ".claude/projects/-private-tmp-claude-501-imp1");
  mkdirSync(project, { recursive: true });
  copyFileSync(join(import.meta.dirname, "../../fixtures/claude-2.1.328/transcripts/denied-and-allowed.jsonl"), join(project, `${id}.jsonl`));
  // A session a script ran with `claude -p` isn't offered.
  const scripted = "3f2b8d14-6a7c-4e91-b0d5-9e8f7a6b5c40";
  const batch = join(home, ".claude/projects/-private-tmp-claude-501-batch");
  mkdirSync(batch, { recursive: true });
  copyFileSync(join(import.meta.dirname, "../../fixtures/claude-2.1.349/transcripts/print.jsonl"), join(batch, `${scripted}.jsonl`));
  ready();
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator("#go-home").click();
  // Its folder as the session wrote it, not the project folder's lossy name.
  const row = page.locator("#outside tr", { hasText: "/private/tmp/claude-501/imp1" });
  await expect(row).toBeVisible();
  await expect(page.locator(`[data-import="${scripted}"]`)).toHaveCount(0);
  await row.locator(`[data-import="${id}"]`).click();
  // The hatch flow opens on it, and says Tasklings didn't watch it.
  await expect(page.locator("#imported-note")).toBeVisible();
  await expect(page.locator(".transcript .turn")).toHaveCount(2);
});

test("a Codex session can be hatched from Home, and says it runs on Claude Code", async ({ page }) => {
  const id = "00000000-0000-7000-8000-000000000001";
  ready();
  mkdirSync(join(home, ".codex/sessions"), { recursive: true });
  // Listed when a page connects, or on Check again.
  tasklings("rpc", "daemon.check");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator("#go-home").click();
  await expect(page.locator("#outside h2")).toHaveText("Other Codex sessions");
  await expect(page.locator("#outside .lede")).toContainText("Run outside Tasklings.");
  const row = page.locator("#outside tr", { hasText: "/Users/me/project" });
  await row.locator(`[data-import="${id}"]`).click();
  await expect(page.locator("#imported-note")).toContainText("Imported from Codex (v0.166.0)");
  await expect(page.locator("#imported-note")).toContainText("will run on Claude Code");
  await expect(page.locator(".transcript .turn")).toHaveCount(2);
});

test("a recipe that doesn't load offers Try again, and removing it asks first", async ({ page }) => {
  ready();
  mkdirSync(join(home, "tasklings/broken-one"), { recursive: true });
  writeFileSync(join(home, "tasklings/broken-one/taskling.toml"), "format = 2\n");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator('.session.taskling[data-name="broken-one"]').click();
  await expect(page.locator("#notice")).toBeVisible();
  await expect(page.locator("#retry-load")).toBeVisible();
  await page.locator("#remove-broken").click();
  await expect(page.getByRole("alertdialog")).toContainText("run history");
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(page.locator("#retry-load")).toBeVisible();
  await page.locator("#remove-broken").click();
  await page.locator("#confirm-remove-broken").click();
  await expect(page.locator('.session.taskling[data-name="broken-one"]')).toHaveCount(0);
});

test("a recipe whose steps need a gh write says a run would stop there", async ({ page }) => {
  ready();
  mkdirSync(join(home, "tasklings/pause-ci"), { recursive: true });
  const text = readFileSync(SPEC, "utf8")
    .replace('name = "greenlight"', 'name = "pause-ci"')
    .replace("Bisect to the breaking commit", "Pause CI with gh workflow disable ci");
  writeFileSync(join(home, "tasklings/pause-ci/taskling.toml"), text);
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator('.session.taskling[data-name="pause-ci"]').click();
  await expect(page.locator("#gh-writes")).toContainText("stops at gh workflow disable.");
  // Reads (gh run list, gh run view) don't count.
  await expect(page.locator("#gh-writes")).not.toContainText("gh run");
});

test("a form takes the focus, says what went wrong beside its button, and Escape leaves it", async ({ page }) => {
  ready();
  const spec = readFileSync(SPEC, "utf8");
  for (const [name, engine] of [["formed", "claude"], ["for-codex", "codex"]] as const) {
    mkdirSync(join(home, `tasklings/${name}`), { recursive: true });
    writeFileSync(join(home, `tasklings/${name}/taskling.toml`), spec.replace('name = "greenlight"', `name = "${name}"`).replace('engine = "claude"', `engine = "${engine}"`));
  }
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.setViewportSize({ width: 1000, height: 480 });
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);

  // ⌘K offers to run only what can run.
  await expect(page.locator('.session.taskling[data-name="for-codex"]')).toBeVisible();
  await page.locator("#cmdk").click();
  await page.locator("#palette-input").fill("for");
  await expect(page.locator("#palette-list")).toContainText("Run formed…");
  await expect(page.locator("#palette-list")).toContainText("for-codex");
  await expect(page.locator("#palette-list")).not.toContainText("Run for-codex…");
  await page.keyboard.press("Escape");

  // Run, by the keyboard alone, with a folder under `~` that isn't there.
  await page.locator('.session.taskling[data-name="formed"]').click();
  await page.locator("#run").focus();
  await page.keyboard.press("Enter");
  await expect(page.locator("#run-repo")).toBeFocused();
  await page.keyboard.type("~/nowhere");
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect(page.locator(".pfoot [role=alert]")).toContainText(`There's no folder at ${join(home, "nowhere")}`);
  await expect(page.locator("#run-repo")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(page.locator("#run")).toBeFocused();

  // A save that fails at the bottom of a long form says so there; Escape
  // doesn't throw away what was typed.
  await page.locator("#edit").click();
  await page.getByLabel("step 1", { exact: true }).fill("Look again");
  await page.keyboard.press("Escape");
  await expect(page.getByLabel("step 1", { exact: true })).toHaveValue("Look again");
  writeFileSync(join(home, "tasklings/formed/taskling.toml"), spec.replace('name = "greenlight"', 'name = "formed"').replace("version = 1", "version = 2"));
  await page.locator("#save").click();
  await expect(page.locator(".pfoot [role=alert]")).toContainText("changed since you started editing");
  await expect(page.locator(".pfoot [role=alert]")).toBeInViewport();
  await expect(page.getByLabel("step 1", { exact: true })).toHaveValue("Look again");
});
