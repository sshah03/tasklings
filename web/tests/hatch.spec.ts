// The whole hatch flow in a real browser: a live terminal whose trace is the
// recorded fix-on-branch session, and a stub `claude` that is the terminal
// when run interactively and replays recorded distiller passes with -p.
import { expect, test } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BIN = join(import.meta.dirname, "../../target/debug/tasklings");
const FIXTURES = join(import.meta.dirname, "../../fixtures/claude-2.1.327/print-json");
const TRACE = join(import.meta.dirname, "../../crates/tasklings-core/tests/trace/fix-on-branch/trace.jsonl");
const RECORDED = "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5";
const home = mkdtempSync(join(tmpdir(), "tl-"));
const env = { ...process.env, HOME: home, TASKLINGS_HOME: home, CODEX_HOME: join(home, ".codex"), CLAUDE_CONFIG_DIR: join(home, ".claude"), TASKLINGS_CLAUDE_BIN: join(home, "stub") };

function tasklings(...args: string[]): string {
  return execFileSync(BIN, args, { env, encoding: "utf8" });
}

test.beforeAll(() => {
  ["pass1-draft.json", "pass2-questions.json", "pass3-final.json"].forEach((name, i) => {
    writeFileSync(join(home, `response-${i + 1}.json`), readFileSync(join(FIXTURES, name)));
  });
  writeFileSync(
    join(home, "stub"),
    `#!/bin/sh
case " $* " in
  *" -p "*) cd '${home}'; n=$(($(cat count 2>/dev/null || echo 0) + 1)); echo $n > count
            cat > prompt-$n.txt; while [ -f hold ]; do sleep 0.05; done; cat response-$n.json ;;
  *) exec cat ;;
esac
`,
  );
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

test("a session hatches into an installed taskling", async ({ page }) => {
  const { id } = JSON.parse(tasklings("rpc", "session.open", JSON.stringify({ cwd: home })));
  // Give the live terminal the recorded session's history, once its own
  // launch line has been written, with a look at a page in the user's
  // Chrome in its first turn (the recorded call, as the hook gives it).
  await expect.poll(() => existsSync(join(home, "traces", `${id}.jsonl`))).toBe(true);
  const lines = readFileSync(TRACE, "utf8").replaceAll(RECORDED, id).split("\n");
  const firstTurn = lines.findIndex((l) => l.includes('"UserPromptSubmit"'));
  const promptId: string = JSON.parse(lines[firstTurn]!).event.prompt_id;
  const navigate = JSON.parse(readFileSync(join(import.meta.dirname, "../../fixtures/claude-2.1.349/pre-tool-use/chrome-navigate.json"), "utf8"));
  const script = JSON.parse(readFileSync(join(import.meta.dirname, "../../fixtures/claude-2.1.349/pre-tool-use/chrome-javascript_tool.json"), "utf8"));
  const at = JSON.parse(lines[firstTurn]!).ts_ms;
  // And with connectors: one read, one that changes something.
  const recorded = JSON.parse(readFileSync(join(import.meta.dirname, "../../fixtures/claude-2.1.354/pre-tool-use/connector.json"), "utf8"));
  const connected = ["mcp__claude_ai_Google_Calendar__list_events", "mcp__claude_ai_Gmail__create_draft"].map((tool_name, i) =>
    JSON.stringify({ v: 1, ts_ms: at + 3 + i, event: { ...recorded, tool_name, tool_input: {}, tool_use_id: `toolu_c${i}`, session_id: id, prompt_id: promptId } }),
  );
  const visit = JSON.stringify({ v: 1, ts_ms: at + 1, event: { ...navigate, session_id: id, prompt_id: promptId } });
  const ran = JSON.stringify({ v: 1, ts_ms: at + 2, event: { ...script, session_id: id, prompt_id: promptId } });
  lines.splice(firstTurn + 1, 0, visit, ran, ...connected);
  writeFileSync(join(home, "traces", `${id}.jsonl`), lines.join("\n"));
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);

  // A repeatable-looking session gets the full Hatch button.
  const hatch = page.locator("#hatch");
  await expect(hatch).toHaveClass(/primary/);
  await hatch.click();

  // Step 1: describe and pick the turns.
  await expect(page.locator(".stepper li[aria-current=step]")).toContainText("Describe");
  // Typing a turn number keeps the field focused (it used to be rebuilt per key).
  const from = page.getByLabel("From turn");
  await from.click();
  await from.press("Backspace");
  // Empty isn't a turn: nothing can be read until it is (never the old range).
  await expect(page.getByRole("button", { name: "Read turns", exact: true })).toBeDisabled();
  await page.keyboard.type("2");
  await expect(from).toBeFocused();
  await expect(page.getByRole("button", { name: /^Read turns? 2(–\d+)?$/ })).toBeEnabled();
  await expect(page.locator(".turn.out")).toHaveCount(1);
  await page.getByRole("button", { name: "Whole session" }).click();
  await page.locator("#describe").fill("Fix failing tests and land the fix my way");
  await page.getByRole("button", { name: /^Read turns? \d/ }).click();

  // Step 2: the recipe from pass 1; drop the last step.
  const steps = page.locator(".rstep");
  const draft = JSON.parse(readFileSync(join(FIXTURES, "pass1-draft.json"), "utf8")).structured_output;
  await expect(steps).toHaveCount(draft.steps.length);
  const dropped: string = draft.steps.at(-1).text;
  // Its commands read as code, without the backticks.
  await expect(steps.first().locator("code").first()).toHaveText("git status");
  await expect(steps.first()).not.toContainText("`");
  // Editing a step low on a short window leaves the page where it was.
  const size = page.viewportSize()!;
  await page.setViewportSize({ width: size.width, height: 420 });
  const pane = page.locator(".pbody");
  const step = steps.nth(2);
  await step.evaluate((e) => e.scrollIntoView({ block: "start" }));
  const scrolled = await pane.evaluate((e) => e.scrollTop);
  expect(scrolled).toBeGreaterThan(0);
  await step.getByRole("button", { name: /^Edit step/ }).click();
  await expect(step.getByRole("textbox")).toBeFocused();
  expect(await pane.evaluate((e) => e.scrollTop)).toBe(scrolled);
  // The box shows the whole step, wrapped, and Enter is done.
  const box = step.getByRole("textbox");
  expect(await box.evaluate((e) => e.clientHeight > 30 && e.scrollHeight <= e.clientHeight + 1)).toBe(true);
  await box.press("End");
  await box.pressSequentially(" Then say so.");
  await box.press("Enter");
  await expect(step.getByRole("textbox")).toHaveCount(0);
  await expect(step.locator(".tt")).toContainText("Then say so.");

  // Back to Describe: unchanged, Continue returns to the recipe as it was
  // left; changed, Claude drafts it again and the old attempt goes.
  const current = page.locator(".stepper li[aria-current=step]");
  await page.locator("#back").click();
  await expect(current).toContainText("Describe");
  await expect(page.locator("#next")).toHaveText("Continue");
  await page.locator("#next").click();
  await expect(current).toContainText("Recipe");
  await expect(step.locator(".tt")).toContainText("Then say so.");
  ["pass1-draft.json", "pass2-questions.json", "pass3-final.json"].forEach((name, i) => {
    writeFileSync(join(home, `response-${i + 2}.json`), readFileSync(join(FIXTURES, name)));
  });
  await page.getByRole("button", { name: "Back to Describe" }).click();
  await page.locator("#describe").fill("Fix the failing tests on a branch");
  await expect(page.locator("#next")).toHaveText(/^Read turns/);
  await page.locator("#next").click();
  await expect(current).toContainText("Recipe");
  await expect(steps).toHaveCount(draft.steps.length);
  await expect(step.locator(".tt")).not.toContainText("Then say so.");
  expect(readFileSync(join(home, "prompt-2.txt"), "utf8")).toContain("Fix the failing tests on a branch");
  const { hatches } = JSON.parse(tasklings("rpc", "hatch.list"));
  expect(hatches.filter((x: { session: string }) => x.session === id)).toHaveLength(1);
  await page.setViewportSize(size);
  await steps.last().getByRole("checkbox").uncheck();
  await expect(page.locator("#next")).toBeEnabled();
  await page.locator("#next").click();

  // Step 3: answer every question; check-in questions have no default.
  const questions = JSON.parse(readFileSync(join(FIXTURES, "pass2-questions.json"), "utf8")).structured_output.questions;
  const groups = page.getByRole("radiogroup");
  await expect(groups).toHaveCount(questions.length);
  await expect(page.locator("#next")).toBeDisabled();
  for (let i = 0; i < questions.length; i++) await groups.nth(i).getByRole("radio").first().check();
  // The takeover fits between the bars: Continue is on screen, not under
  // the status bar.
  await expect(page.locator("#next")).toBeInViewport({ ratio: 1 });
  await page.locator("#never").fill("never force-push");
  await page.locator("#next").click();

  // Step 4: only the name and look; a name that isn't a command can't go on.
  await expect(page.locator(".stepper li[aria-current=step]")).toContainText("Name");
  await expect(page.getByText("What it will do")).toHaveCount(0);
  await page.locator("#tname").fill("Fix Tests");
  await expect(page.locator("#next")).toBeDisabled();
  await page.locator("#tname").fill("fix-tests");

  // Back a step: the answers are still there. Back to the recipe: its edits
  // are, and going on asks Claude for the questions and final recipe again.
  writeFileSync(join(home, "response-5.json"), readFileSync(join(FIXTURES, "pass2-questions.json")));
  writeFileSync(join(home, "response-6.json"), readFileSync(join(FIXTURES, "pass3-final.json")));
  await page.locator("#back").click();
  await expect(page.locator(".stepper li[aria-current=step]")).toContainText("Questions");
  await expect(groups.first().getByRole("radio").first()).toBeChecked();
  await expect(page.locator("#never")).toHaveValue("never force-push");
  await page.getByRole("button", { name: "Back to Recipe" }).click();
  await expect(page.locator(".stepper li[aria-current=step]")).toContainText("Recipe");
  await expect(steps.last().getByRole("checkbox")).not.toBeChecked();
  await page.locator("#next").click();
  await expect(groups).toHaveCount(questions.length);
  for (let i = 0; i < questions.length; i++) await groups.nth(i).getByRole("radio").first().check();
  await page.locator("#next").click();
  await expect(page.locator(".stepper li[aria-current=step]")).toContainText("Name");
  await expect(page.locator("#tname")).toHaveValue("fix-tests");
  expect(readFileSync(join(home, "prompt-5.txt"), "utf8")).not.toContain(dropped);
  await page.locator("#next").click();

  // Step 5: who it is, then everything it will do; hatching installs.
  await expect(page.locator(".stepper li[aria-current=step]")).toContainText("Review");
  await expect(page.locator(".review-head h2")).toHaveText("fix-tests");
  await expect(page.locator(".pbody ol.steps li").first()).toBeVisible();
  // Its permissions come first, as a run would get them.
  await expect(page.locator("#permissions")).toContainText("Its own worktree");
  // It went to x.com in the user's Chrome: its runs get the browser there.
  await expect(page.locator("#permissions")).toContainText("Your Chrome, signed in as you. Opens x.com without asking");
  await expect(page.locator("#attended")).toContainText("reads from your connectors and uses your browser");
  // It ran a script there without asking, so its runs may too, unless the
  // user says otherwise; the permissions follow the choice.
  const choice = page.locator("#browser-actions");
  await expect(choice).toContainText("Your session clicked, typed or ran scripts");
  await expect(choice.getByRole("radio", { name: /Allow clicks/ })).toBeChecked();
  await expect(page.locator("#permissions")).toContainText("Reading, clicking, typing and running scripts don't ask.");
  await choice.getByRole("radio", { name: /Ask before/ }).check();
  await expect(page.locator("#permissions")).toContainText("Clicks, typing and scripts ask each time.");
  await page.locator("#browser-actions").getByRole("radio", { name: /Allow clicks/ }).check();
  // Its runs read the calendar as the session did; the draft still asks.
  await expect(page.locator("#permissions")).toContainText("Reads Google Calendar (list events) as you");
  await expect(page.locator("#connectors-note")).toContainText("also used Gmail (create draft). Runs ask each time");
  // What pass 3 changed against the reviewed recipe is spelled out.
  await expect(page.locator(".changes summary")).toContainText("since you reviewed the recipe");
  await expect(page.locator(".changes li").first()).toBeHidden();
  await page.locator(".changes summary").click();
  await expect(page.locator(".changes li").first()).toContainText("Step:");
  // Back to the name keeps it.
  await page.locator("#change-look").click();
  await expect(page.locator("#tname")).toHaveValue("fix-tests");
  await page.locator("#next").click();
  await page.getByRole("button", { name: "Hatch fix-tests" }).click();
  await expect(page.locator(".born h2")).toHaveText("fix-tests", { timeout: 10_000 });
  // The recorded passes: 0.081 + 0.102 + 0.090, the last two paid for
  // again after going back.
  await expect(page.locator("#hatch-cost")).toContainText("$0.46 at API prices");

  // Pass 2 saw the edited recipe, and the skill is installed with its look.
  expect(readFileSync(join(home, "prompt-3.txt"), "utf8")).not.toContain(dropped);
  expect(existsSync(join(home, ".claude/skills/fix-tests/SKILL.md"))).toBe(true);
  expect(readFileSync(join(home, "tasklings/fix-tests/taskling.toml"), "utf8")).toContain("[look]");
  expect(readFileSync(join(home, "tasklings/fix-tests/taskling.toml"), "utf8")).toMatch(/\[tools\.browser\]\nsites = \[\s*"x\.com",?\s*\]\nactions = "allow"/);

  // Test run: the new taskling's Run form, on the session's own folder.
  await page.locator("#test-run").click();
  await expect(page.locator(".dhead h1")).toHaveText("Run fix-tests");
  await expect(page.locator("#run-repo")).toHaveValue(/.+/);
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(page.locator("#run")).toBeVisible();
});

test("an ended session can still be hatched, cancelled, resumed and started over", async ({ page, context }) => {
  const { id } = JSON.parse(tasklings("rpc", "session.open", JSON.stringify({ cwd: home })));
  await expect.poll(() => existsSync(join(home, "traces", `${id}.jsonl`))).toBe(true);
  writeFileSync(join(home, "traces", `${id}.jsonl`), readFileSync(TRACE, "utf8").replaceAll(RECORDED, id));
  tasklings("rpc", "session.close", JSON.stringify({ id }));
  writeFileSync(join(home, "count"), "0");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);

  // Ended sessions are listed under Recent and can be hatched.
  const ended = page.locator(`.session[data-id="${id}"]`);
  await expect(page.locator("nav h2", { hasText: "Recent" })).toBeVisible();
  await ended.click();
  await expect(page.locator("#notice")).toContainText("has ended");
  await page.locator("#hatch").click();

  // A pass held open can be cancelled; leaving and coming back resumes.
  writeFileSync(join(home, "hold"), "");
  await page.getByRole("button", { name: /^Read turns? \d/ }).click();
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(page.getByRole("button", { name: "Try again" })).toBeVisible();
  await page.locator("#leave").click();
  await expect(page.locator("#hatch")).toHaveText(/Resume hatching/);
  // Resuming shows its turns, so the session stays on the list meanwhile.
  expect(() => tasklings("rpc", "session.remove", JSON.stringify({ id }))).toThrow(/isn't finished/);
  await page.locator("#hatch").click();
  await expect(page.locator(".stepper li[aria-current=step]")).toContainText("Recipe");

  // The same attempt open in a second window…
  const other = await context.newPage();
  await other.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await other.locator(`.session[data-id="${id}"]`).click();
  await other.locator("#hatch").click();
  await expect(other.locator(".stepper li[aria-current=step]")).toContainText("Recipe");

  // Start over asks first (Keep it changes nothing), then throws the attempt
  // away and begins again at Describe…
  await page.locator("#start-over").click();
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(page.locator(".stepper li[aria-current=step]")).toContainText("Recipe");
  await page.locator("#start-over").click();
  await page.locator("#confirm-start-over").click();
  await expect(page.locator(".stepper li[aria-current=step]")).toContainText("Describe");
  const { hatches } = JSON.parse(tasklings("rpc", "hatch.list"));
  expect(hatches.filter((x: { session: string }) => x.session === id)).toHaveLength(0);
  // …and the other window closes it, back to a plain Hatch button.
  await expect(other.locator(".stepper")).toHaveCount(0);
  await expect(other.locator("#hatch")).toHaveText(/Hatch a Taskling/);
  await other.close();

  // If the daemon goes away, the page says so instead of freezing.
  rmSync(join(home, "hold"));
  tasklings("stop");
  await expect(page.locator("#notice")).toContainText("Lost the connection");
});


test("the library shows, edits, restyles and removes a taskling", async ({ page, context }) => {
  // Runs after the first test installed fix-tests in this home.
  tasklings("rpc", "daemon.status");
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  const row = page.locator('.session.taskling[data-name="fix-tests"]');
  await row.click();
  await expect(page.locator(".dhead h1")).toHaveText("fix-tests");
  await expect(page.getByText("Version 1")).toBeVisible();

  // Edit: a direct spec edit makes version 2.
  await page.getByRole("button", { name: "Edit" }).click();
  await page.getByRole("textbox", { name: "step 1", exact: true }).fill("Run the tests first and read the failures");
  // How approved work is published follows the user's own workflow.
  await page.getByRole("radio", { name: /Push to the starting branch/ }).check();
  // A long step wraps: all of it is in view.
  const long = page.getByRole("textbox", { name: "step 2", exact: true });
  expect(await long.evaluate((e) => e.scrollHeight - e.clientHeight)).toBeLessThanOrEqual(0);
  expect((await long.boundingBox())!.height).toBeGreaterThan(40);
  // And what its runs cost: a smaller model than the user's own default.
  await expect(page.locator("#edit-model")).toHaveValue("");
  await page.locator("#edit-model").selectOption("haiku");
  await page.locator("#save").click();
  await expect(page.getByText("Version 2")).toBeVisible();
  await expect(page.locator(".detail section", { hasText: "Model" })).toContainText("Haiku");
  // The skill it wrote is a click away, and stays open over an update.
  const skill = page.locator("#exports pre.code");
  await expect(page.locator("#exports summary")).toHaveText("Skill files");
  await expect(skill).toBeHidden();
  await page.locator("#exports summary").click();
  await expect(skill).toContainText("name: \"fix-tests\"");
  tasklings("rpc", "taskling.pause", JSON.stringify({ name: "fix-tests", paused: true }));
  await expect(page.locator(".tag")).toHaveText("Paused");
  await expect(skill).toBeVisible();
  tasklings("rpc", "taskling.pause", JSON.stringify({ name: "fix-tests", paused: false }));
  await expect(page.locator(".detail")).toContainText("Run the tests first and read the failures");
  // History: v2 changed the steps and publishing; rolling back to v1 makes v3.
  await expect(page.locator("#history tbody tr").first()).toContainText("Steps, publishing, model");
  await page.locator("#history summary").click();
  await page.locator('[data-rollback="1"]').click();
  await expect(page.getByRole("alertdialog")).toContainText("This changes the steps, publishing and model and saves version 3.");
  await page.locator("#confirm-rollback").click();
  await expect(page.getByText("Version 3")).toBeVisible();
  await expect(page.locator(".detail")).not.toContainText("Run the tests first and read the failures");
  // And forward again, to keep the edit for what follows.
  await page.locator('[data-rollback="2"]').click();
  await page.locator("#confirm-rollback").click();
  await expect(page.getByText("Version 4")).toBeVisible();
  await expect(page.locator(".detail")).toContainText("Run the tests first and read the failures");
  await expect(page.locator("#may summary")).toContainText("Push to the starting branch");
  expect(readFileSync(join(home, "tasklings/fix-tests/taskling.toml"), "utf8")).toContain('publish = "branch"');
  expect(readFileSync(join(home, "tasklings/fix-tests/taskling.toml"), "utf8")).toContain('model = "haiku"');
  expect(readFileSync(join(home, ".claude/skills/fix-tests/SKILL.md"), "utf8")).toContain("Run the tests first");

  // Its browser: hatched with x.com, so it runs only when started. A site
  // typed as an address is kept as a site, and actions can be allowed.
  await expect(page.locator("#attended")).toContainText("because it reads from your connectors and uses your browser.");
  await expect(page.locator("#automate")).toHaveCount(0);
  await page.getByRole("button", { name: "Edit" }).click();
  await expect(page.getByRole("textbox", { name: "site 1", exact: true })).toHaveValue("x.com");
  await page.locator("#edit-browser").getByRole("button", { name: "Add site" }).click();
  await page.getByRole("textbox", { name: "site 2", exact: true }).fill("https://www.news.ycombinator.com/item?id=1");
  await page.getByRole("radio", { name: /Allow clicks/ }).check();
  // Its connector can be taken away; the browser alone still keeps it attended.
  await page.locator("#edit-connectors").getByRole("checkbox", { name: "Google Calendar (list events)" }).uncheck();
  await page.locator("#save").click();
  await expect(page.getByText("Version 5")).toBeVisible();
  await expect(page.locator("#permissions")).not.toContainText("Google Calendar");
  await expect(page.locator("#attended")).toContainText("because it uses your browser.");
  await expect(page.locator("#permissions")).toContainText("Opens x.com, news.ycombinator.com without asking");
  await expect(page.locator("#permissions")).toContainText("Reading, clicking, typing and running scripts don't ask.");
  expect(readFileSync(join(home, "tasklings/fix-tests/taskling.toml"), "utf8")).toMatch(/\[tools\.browser\]\nsites = \[\s*"x\.com",\s*"news\.ycombinator\.com",\s*\]\nactions = "allow"/);

  // The menu closes on Escape and on a click elsewhere.
  await page.locator("#more summary").click();
  await expect(page.locator("#change-look")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("#change-look")).toBeHidden();
  await page.locator("#more summary").click();
  await page.locator(".dhead h1").click();
  await expect(page.locator("#change-look")).toBeHidden();
  // Change mascot: same version.
  await page.locator("#more summary").click();
  await page.locator("#change-look").click();
  await page.getByRole("button", { name: "Frog" }).click();
  await page.locator("#save-look").click();
  await expect(page.locator("#more")).toBeVisible();
  await expect.poll(() => readFileSync(join(home, "tasklings/fix-tests/taskling.toml"), "utf8")).toContain('species = "frog"');
  await expect(page.getByText("Version 5")).toBeVisible();

  // Pause: Resume takes Run's place.
  await page.locator("#more summary").click();
  await page.locator("#pause").click();
  await expect(page.locator(".dhead h1")).toContainText("Paused");
  await expect(page.locator("#run")).toHaveCount(0);
  await page.locator("#pause").click();
  await expect(page.locator("#run")).toBeEnabled();

  // Remove, confirmed inline; the same page open in another window goes too.
  const other = await context.newPage();
  await other.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await other.locator('.session.taskling[data-name="fix-tests"]').click();
  await expect(other.locator(".dhead h1")).toHaveText("fix-tests");
  await page.locator("#more summary").click();
  await page.locator("#remove").click();
  await page.locator("#confirm-remove").click();
  await expect(row).toHaveCount(0);
  expect(existsSync(join(home, ".claude/skills/fix-tests"))).toBe(false);
  // The other window is back Home.
  await expect(other.locator(".dhead")).toHaveCount(0);
  await expect(other.locator(".bar h1")).toHaveText("Tasklings");
});

test("a session with several hatches under way asks which to go on with", async ({ page }) => {
  const { id } = JSON.parse(tasklings("rpc", "session.open", JSON.stringify({ cwd: home })));
  await expect.poll(() => existsSync(join(home, "traces", `${id}.jsonl`))).toBe(true);
  writeFileSync(join(home, "traces", `${id}.jsonl`), readFileSync(TRACE, "utf8").replaceAll(RECORDED, id));
  tasklings("rpc", "session.close", JSON.stringify({ id }));
  // Two jobs from one long session, each from its own turns.
  writeFileSync(join(home, "hold"), "");
  const first = JSON.parse(tasklings("rpc", "hatch.start", JSON.stringify({ session: id, from: 1, to: 1, describe: "The first job" }))).id;
  const second = JSON.parse(tasklings("rpc", "hatch.start", JSON.stringify({ session: id, from: 2, to: 2, describe: "The second job" }))).id;
  const { port, token } = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
  await page.goto(`http://127.0.0.1:${port}/#t=${token}`);
  await page.locator(`.session[data-id="${id}"]`).click();
  await page.locator("#hatch").click();
  const choice = page.locator("#hatch-choice");
  await expect(choice).toContainText("2 unfinished hatches from this session");
  await expect(choice.locator("li")).toHaveCount(2);
  await expect(choice).toContainText("The first job");
  await expect(choice).toContainText("The second job");
  // The one picked is the one resumed.
  await choice.locator(`[data-attempt="${first}"]`).click();
  await expect(page.locator(".stepper")).toBeVisible();
  for (const attempt of [first, second]) tasklings("rpc", "hatch.cancel", JSON.stringify({ id: attempt }));
  rmSync(join(home, "hold"));
});
