// "Hatch a Taskling": the full-screen flow from the approved mock, with a
// review of everything as its last step.
// The daemon owns the attempt (hatch.* methods); this view mirrors it from
// `hatch` notifications, so leaving and coming back resumes where you were.
// Model and user text only ever goes in as textContent.

import { drawn, defaultLook } from "../common/mascot.js";
import type { Look } from "../common/mascot.js";
import type { Answer, Change, Draft, Hatch, SessionDetail, SessionEntry } from "../common/protocol.js";
import type { Daemon } from "../rpc.js";
import { h, svg } from "./elements.js";
import type { Child } from "./elements.js";
import { dollars } from "./home.js";
import { lookPicks } from "./look.js";
import { inline } from "./prose.js";
import { permissionsTable } from "./taskling.js";

/** The hatch's scrolling panes: the session on the left, the step on the right. */
const SCROLLERS = [".transcript", ".pbody"];
const STEPS = ["Describe", "Recipe", "Questions", "Name and look", "Review"];
/** A taskling's name is also its slash command. */
const NAME = /^[a-z0-9]+(-[a-z0-9]+)*$/;

/** "1 step", "3 steps". */
function count(n: number | undefined, word: string): string {
  const k = n ?? 0;
  return `${k} ${word}${k === 1 ? "" : "s"}`;
}
const FALLBACK: Look = { species: "chick", body: "#E2B13C", shell: "#F0ECE2", pattern: "plain", eyes: "dot" };

interface RecipeRow {
  text: string;
  turns: number[];
  on: boolean;
  editing: boolean;
}

export class HatchFlow {
  private step = 0;
  private phase: "steps" | "hatching" | "born" = "steps";
  /** "Start over" is being confirmed: it throws the draft and answers away. */
  private confirmingStartOver = false;
  private eggState: "egg" | "crack" | "hatched" = "egg";
  private attempt: Hatch | null = null;
  private describe = "";
  private from = 1;
  private to: number;
  /** Range fields (by label) holding something that isn't a turn. */
  private badRange = new Set<string>();
  private rows: RecipeRow[] = [];
  private inputs: Draft["inputs"] = [];
  private answers: (Answer | null)[] = [];
  private never = "";
  private name = "";
  private look: Look = FALLBACK;
  /** Whether its runs may click, type and run scripts on its sites without
   * asking: chosen at Review, first as the session did (null until then). */
  private actions: "ask" | "allow" | null = null;
  private hover: number[] = [];
  private error: string | null = null;
  private busy = false;
  /** Closed: late replies and timers must not touch the page any more. */
  private dead = false;
  private close: () => void;
  private startOver: (attempt: string | null) => void;
  private testRun: (name: string) => void;

  constructor(
    private root: HTMLElement,
    private daemon: Daemon,
    private session: SessionEntry,
    private detail: SessionDetail,
    actions: { close: () => void; startOver: (attempt: string | null) => void; testRun: (name: string) => void },
    resume: Hatch | null,
  ) {
    this.close = actions.close;
    this.startOver = actions.startOver;
    this.testRun = actions.testRun;
    this.to = detail.turns.length;
    if (resume) this.adopt(resume);
    this.render();
  }

  dispose(): void {
    this.dead = true;
  }

  /** A `hatch` notification: follow our attempt. */
  /** The attempt on screen, once there is one. */
  get attemptId(): string | null {
    return this.attempt?.id ?? null;
  }

  update(attempt: Hatch): void {
    if (this.dead || attempt.id !== this.attempt?.id) return;
    this.adopt(attempt);
    this.render();
  }

  private adopt(attempt: Hatch): void {
    const first = this.attempt === null;
    this.attempt = attempt;
    if (first) {
      this.describe = attempt.describe;
      this.from = attempt.from;
      this.to = attempt.to;
    }
    // Back on Describe, the user stays there until they go on.
    const follow = first || this.step !== 0;
    if (follow) this.followStage(attempt);
    if (attempt.stage === "installed" && this.phase === "steps") this.phase = "born";
  }

  /** The step the attempt's stage is at. */
  private followStage(attempt: Hatch): void {
    if (attempt.stage === "drafting" || attempt.stage === "review") this.step = 1;
    if (attempt.stage === "review" && attempt.running === null && this.rows.length === 0 && attempt.draft) {
      this.rows = attempt.draft.steps.map((s) => ({ text: s.text, turns: s.turns, on: true, editing: false }));
      this.inputs = attempt.draft.inputs.map((i) => ({ ...i }));
    }
    if (attempt.stage === "interview" || (attempt.stage === "review" && attempt.running === 2)) this.step = 2;
    if (attempt.stage === "interview" && attempt.questions && this.answers.length === 0) {
      this.answers = attempt.questions.questions.map((q) => (q.recommended ? { option: q.recommended } : null));
    }
    if (attempt.stage === "finalizing") this.step = 2;
    if (attempt.stage === "naming" && this.step < 3) {
      this.step = 3;
      // Back here after going back: the name and look already picked stay.
      if (this.name === "") {
        this.name = attempt.final?.name ?? "";
        this.look = defaultLook(this.name);
      }
    }
  }

  private async act(work: () => Promise<unknown>): Promise<void> {
    this.busy = true;
    this.error = null;
    this.render();
    try {
      await work();
    } catch (error) {
      this.error = (error as Error).message;
    }
    if (this.dead) return;
    this.busy = false;
    this.render();
  }

  // ---- actions ----

  /** Back on Describe with nothing changed: the attempt goes on. */
  private unchanged(): boolean {
    const old = this.attempt;
    return old !== null && old.describe.trim() === this.describe.trim() && old.from === this.from && old.to === this.to;
  }

  private start(): void {
    const old = this.attempt;
    if (old && this.unchanged()) {
      this.step = 1;
      this.followStage(old);
      this.render();
      return;
    }
    void this.act(async () => {
      const { id } = await this.daemon.call("hatch.start", {
        session: this.session.id,
        from: this.from,
        to: this.to,
        describe: this.describe.trim() || undefined,
      });
      // A new reading: what came of the old one goes with it.
      this.attempt = null;
      this.rows = [];
      this.inputs = [];
      this.answers = [];
      this.name = "";
      this.actions = null;
      this.adopt(await this.daemon.call("hatch.get", { id }));
      this.step = 1;
      // Discarded once the new one is on screen, so its notice closes nothing.
      if (old) await this.daemon.call("hatch.discard", { id: old.id });
    });
  }

  private editedDraft(): Draft {
    const draft = this.attempt!.draft!;
    return {
      ...draft,
      steps: this.rows.filter((r) => r.on).map((r) => ({ text: r.text.trim(), turns: r.turns })),
      inputs: this.inputs,
    };
  }

  private toQuestions(): void {
    const id = this.attempt!.id;
    void this.act(async () => {
      await this.daemon.call("hatch.edit", { id, draft: this.editedDraft() });
      this.adopt(await this.daemon.call("hatch.questions", { id }));
    });
  }

  /** Back to an earlier step to change it. The recipe and questions are
   * the daemon's (going on asks Claude again); the name and look are ours. */
  private goBack(step: number): void {
    if (step === 0 || step === 3) {
      this.step = step;
      this.render();
      return;
    }
    const id = this.attempt!.id;
    void this.act(async () => {
      // A changed recipe gets new questions, so the old answers go.
      if (step === 1) this.answers = [];
      this.adopt(await this.daemon.call("hatch.back", { id, to: step === 1 ? "review" : "interview" }));
      this.step = step;
    });
  }

  /** The steps the user can go back to from here. */
  private canGoBack(step: number): boolean {
    if (this.phase !== "steps" || this.busy || this.attempt?.running || !this.attempt) return false;
    return step >= 0 && step < this.step;
  }

  private answersComplete(): boolean {
    const questions = this.attempt?.questions?.questions ?? [];
    return questions.every((_, i) => {
      const a = this.answers[i];
      return a && ("option" in a || a.other.trim() !== "");
    });
  }

  private submitAnswers(): void {
    const id = this.attempt!.id;
    const answers = this.answers.map((a) => a!);
    const never = this.never.trim() || null;
    void this.act(async () => {
      this.adopt(await this.daemon.call("hatch.answer", { id, answers: { answers, never } }));
    });
  }

  private hatch(): void {
    const id = this.attempt!.id;
    void this.act(async () => {
      await this.daemon.call("hatch.install", { id, name: this.name.trim(), look: this.look, browser_actions: this.browserActions() });
      this.phase = "hatching";
      // With reduced motion asked for, the egg goes straight to hatched.
      const still = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      for (const [state, ms] of still ? ([["hatched", 0]] as const) : ([["egg", 600], ["crack", 500], ["hatched", 700]] as const)) {
        this.eggState = state;
        this.render();
        await new Promise((r) => setTimeout(r, ms));
      }
      if (this.dead) return;
      this.adopt(await this.daemon.call("hatch.get", { id }));
      this.phase = "born";
    });
  }

  private retry(): void {
    const id = this.attempt!.id;
    void this.act(async () => this.adopt(await this.daemon.call("hatch.retry", { id })));
  }

  private cancel(): void {
    const id = this.attempt!.id;
    void this.act(async () => this.adopt(await this.daemon.call("hatch.cancel", { id })));
  }

  // ---- views ----

  render(): void {
    if (this.dead) return;
    // Rebuilding replaces every control: put focus back where it was, and
    // keep each pane where it was scrolled to.
    const focusKey = (document.activeElement as HTMLElement | null)?.dataset?.key;
    const scrolled = SCROLLERS.map((sel) => this.root.querySelector(sel)?.scrollTop ?? 0);
    this.build();
    SCROLLERS.forEach((sel, i) => {
      const pane = this.root.querySelector(sel);
      if (pane) pane.scrollTop = scrolled[i]!;
    });
    if (focusKey) this.focusKey(focusKey);
  }

  private focusKey(key: string): void {
    this.root.querySelector<HTMLElement>(`[data-key="${CSS.escape(key)}"]`)?.focus({ preventScroll: true });
  }

  private build(): void {
    const running = this.attempt?.running ?? null;
    const solo = this.step >= 2 || this.phase !== "steps";
    const body =
      this.phase === "hatching"
        ? this.hatchingView()
        : this.phase === "born"
          ? this.bornView()
          : [() => this.describeView(), () => this.recipeView(), () => this.questionsView(), () => this.lookView(), () => this.reviewView()][this.step]!();
    const egg = svg(drawn(this.look, this.phase === "born" ? "hatched" : "egg", "egg" + (running ? " wob" : "")));
    const stepper = h(
      "ol",
      { class: "stepper", "aria-label": "Steps" },
      ...STEPS.map((label, i) => {
        const done = i < this.step || this.phase === "born";
        const mark = h("span", { class: "n" }, done ? "✓" : String(i + 1));
        const li = this.canGoBack(i)
          ? h("li", { class: "done" }, h("button", { class: "link", type: "button", "data-back": String(i), "aria-label": `Back to ${label}`, onclick: () => this.goBack(i) }, mark, label))
          : h("li", { class: done ? "done" : "" }, mark, label);
        if (i === this.step && this.phase === "steps") li.setAttribute("aria-current", "step");
        return li;
      }),
    );
    const source = this.session.title ?? "this session";
    const bar = h(
      "div",
      { class: "hbar" },
      egg,
      h("h1", {}, "Hatch a Taskling"),
      h("span", { class: "src" }, `from “${source}”`),
      h("span", { class: "grow" }),
      stepper,
      this.attempt && this.phase === "steps"
        ? this.confirmingStartOver
          ? h(
              "span",
              { class: "range", role: "alertdialog", "aria-label": "Start over" },
              h("span", { class: "c2" }, "Throw away this draft and your answers?"),
              h("button", { class: "btn", type: "button", onclick: () => ((this.confirmingStartOver = false), this.render()) }, "Keep it"),
              h("button", { class: "btn danger", type: "button", id: "confirm-start-over", onclick: () => this.startOver(this.attempt?.id ?? null) }, "Start over"),
            )
          : h("button", { class: "btn", type: "button", id: "start-over", onclick: () => ((this.confirmingStartOver = true), this.render()) }, "Start over")
        : null,
      h("button", { class: "btn", type: "button", id: "leave", onclick: () => this.close() }, this.phase === "born" ? "Close" : "Leave"),
    );
    const left = solo
      ? null
      : h(
          "div",
          { class: "trace" },
          h("div", { class: "cap" }, this.step === 1 ? "Session transcript · hover a step to see its source" : "Session transcript · read only"),
          this.transcriptView(),
        );
    this.root.replaceChildren(
      h(
        "div",
        { class: "hatching" },
        bar,
        h("div", { class: `hbody${solo ? " solo" : ""}` }, left, h("div", { class: "panel" }, h("div", { class: "pbody" }, ...body), this.footView())),
      ),
    );
  }

  private transcriptView(): HTMLElement {
    const turns = this.detail.turns.map((turn) => {
      const lines: Child[] = [h("span", { class: "u" }, `> ${turn.prompt ?? "(no prompt recorded)"}`)];
      for (const action of turn.actions) {
        const failed = action.outcome !== "ok";
        lines.push(h("span", { class: failed ? "o bad" : "o" }, `${action.tool} ${action.what}${failed ? ` · ${action.outcome.replace("_", " ")}` : ""}`));
      }
      if (turn.reply) lines.push(h("span", { class: "o" }, turn.reply.split("\n")[0] ?? ""));
      const outside = this.step === 0 && (turn.number < this.from || turn.number > this.to);
      const hot = this.hover.includes(turn.number);
      return h(
        "div",
        { class: `turn${outside ? " out" : ""}${hot ? " hot" : ""}`, "data-turn": String(turn.number) },
        h("span", { class: "g" }, String(turn.number)),
        h("span", { class: "c" }, ...lines),
      );
    });
    return h("div", { class: "transcript" }, ...turns);
  }

  private describeView(): Child[] {
    const total = this.detail.turns.length;
    const number = (value: number, set: (n: number) => void, label: string) =>
      h("input", {
        type: "number",
        min: "1",
        max: String(total),
        value: String(value),
        "aria-label": label,
        oninput: (e: Event) => {
          const field = e.target as HTMLInputElement;
          const n = Number(field.value);
          // Not a turn: the range is unusable until it is (never quietly
          // the previous one).
          const ok = field.value.trim() !== "" && Number.isInteger(n) && n >= 1 && n <= total;
          if (ok) {
            set(n);
            this.badRange.delete(label);
          } else {
            this.badRange.add(label);
          }
          field.setAttribute("aria-invalid", String(!ok));
          // In place: re-rendering would take the field away mid-number.
          this.markRange();
          this.updateFoot();
        },
      });
    const textarea = h("textarea", { id: "describe", rows: "3", "aria-label": "What should this taskling do?" }) as HTMLTextAreaElement;
    textarea.value = this.describe;
    textarea.addEventListener("input", () => {
      this.describe = textarea.value;
      // Back here, whether going on drafts again depends on it.
      this.updateFoot();
    });
    return [
      this.detail.imported
        ? h(
            "p",
            { class: "note", id: "imported-note" },
            `${
              this.detail.imported.from === "codex"
                ? `From Codex's history (v${this.detail.imported.version}). Tasklings didn't watch this session, so it can't tell what you were asked about or turned down. The taskling runs on Claude Code.`
                : `From Claude Code's transcript (v${this.detail.imported.version}). Tasklings didn't watch this session, so it can't tell what you were asked about.`
            }${
              this.detail.imported.skipped ? ` ${this.detail.imported.skipped} records couldn't be read.` : ""
            }`,
          )
        : null,
      h("div", { class: "fld" }, h("h2", {}, "What should this taskling do?"), h("p", {}, "A sentence or two. It steers which steps are kept."), textarea),
      h(
        "div",
        { class: "fld" },
        h("h2", {}, "Which part of the session?"),
        h("p", {}, "Uses the highlighted turns."),
        h(
          "div",
          { class: "range" },
          h("label", {}, "Turns ", number(this.from, (n) => (this.from = n), "From turn")),
          h("label", {}, "to ", number(this.to, (n) => (this.to = n), "To turn")),
          h("span", { class: "c3" }, `of ${total}`),
          h("button", { class: "link", type: "button", onclick: () => ((this.from = 1), (this.to = total), this.badRange.clear(), this.render()) }, "Whole session"),
        ),
      ),
    ];
  }

  private recipeView(): Child[] {
    const attempt = this.attempt;
    if (!attempt || attempt.stage === "drafting") {
      return [
        h(
          "div",
          { class: "fld" },
          h("h2", {}, "Reading the session"),
          h("p", {}, "A separate Claude drafts the recipe from these turns. Your terminal isn't touched."),
          h("div", { class: "log" }, attempt?.running ? `Reading turns ${this.from}–${this.to}…` : "Waiting to start…"),
        ),
      ];
    }
    const rows = this.rows.map((row, i) => {
      const keep = h("input", { type: "checkbox", "data-key": `keep-${i}`, "aria-label": `Keep step ${i + 1}`, onchange: () => ((row.on = !row.on), this.render()) });
      (keep as HTMLInputElement).checked = row.on;
      const toggleEdit = () => {
        row.editing = !row.editing;
        this.render();
        // Straight into the text, at its end, without moving the page.
        if (row.editing) {
          this.focusKey(`step-${i}`);
          const box = this.root.querySelector<HTMLTextAreaElement>(`[data-key="step-${i}"]`);
          box?.setSelectionRange(box.value.length, box.value.length);
        }
      };
      const text = row.editing
        ? (() => {
            // As tall as the step's text, growing as it's typed; a step is
            // one paragraph, so Enter is done.
            const box = h("textarea", { class: "step-edit", rows: "1", "data-key": `step-${i}`, "aria-label": `Step ${i + 1}` }) as HTMLTextAreaElement;
            box.value = row.text;
            const fit = () => {
              box.style.height = "auto";
              box.style.height = `${box.scrollHeight + 2}px`;
            };
            box.addEventListener("input", () => {
              row.text = box.value.replace(/\s*\n\s*/g, " ");
              fit();
            });
            box.addEventListener("keydown", (e) => {
              if (e.key === "Enter" && !e.isComposing) {
                e.preventDefault();
                toggleEdit();
              }
            });
            // Sized once it's on the page: focused at once when opened, or
            // in the next frame when the page is rebuilt around it.
            box.addEventListener("focus", fit);
            requestAnimationFrame(fit);
            return box;
          })()
        : h("span", { class: "tt" }, ...inline(row.text));
      const move = (to: number) => () => {
        const [moved] = this.rows.splice(i, 1);
        this.rows.splice(to, 0, moved!);
        this.render();
      };
      return h(
        "div",
        {
          class: `rstep${row.on ? "" : " off"}`,
          onmouseenter: () => ((this.hover = row.turns), this.highlight()),
          onmouseleave: () => ((this.hover = []), this.highlight()),
          // From the keyboard too: any of the step's controls in focus shows
          // the turns it came from.
          onfocusin: () => ((this.hover = row.turns), this.highlight()),
          onfocusout: () => ((this.hover = []), this.highlight()),
        },
        keep,
        h("span", { class: "n" }, String(i + 1)),
        text,
        h(
          "span",
          { class: "acts" },
          h("button", { class: "icon", type: "button", "data-key": `up-${i}`, "aria-label": `Move step ${i + 1} up`, disabled: i === 0, onclick: move(i - 1) }, "↑"),
          h("button", { class: "icon", type: "button", "data-key": `down-${i}`, "aria-label": `Move step ${i + 1} down`, disabled: i === this.rows.length - 1, onclick: move(i + 1) }, "↓"),
          h("button", { class: "icon", type: "button", "data-key": `edit-${i}`, "aria-label": `${row.editing ? "Done editing" : "Edit"} step ${i + 1}`, onclick: toggleEdit }, row.editing ? "✓" : "✎"),
        ),
        h("span", { class: "k" }, row.turns.length ? `from turn ${row.turns.join(", ")}` : "added by you"),
      );
    });
    const inputs = this.inputs.map((input) => {
      const field = h("input", { type: "text", "aria-label": `Default for ${input.name}` }) as HTMLInputElement;
      field.value = input.default;
      field.addEventListener("input", () => (input.default = field.value));
      return h("tr", {}, h("td", { class: "code" }, `{${input.name}}`), h("td", {}, field));
    });
    return [
      h("div", { class: "fld" }, h("h2", {}, "Recipe"), h("p", {}, "Uncheck, reorder or edit. Hover a step to see its source."), h("div", { class: "recipe" }, ...rows)),
      inputs.length
        ? h("div", { class: "fld" }, h("h2", {}, "Inputs"), h("p", {}, "Each run asks for these or uses the defaults below."), h("table", { class: "kv" }, h("tbody", {}, ...inputs)))
        : null,
    ];
  }

  /** Re-marks the selected turns without rebuilding the page. */
  private markRange(): void {
    for (const turn of this.root.querySelectorAll<HTMLElement>(".turn")) {
      const n = Number(turn.dataset.turn);
      turn.classList.toggle("out", n < this.from || n > this.to);
    }
  }

  /** Re-marks hovered turns without rebuilding the page (keeps focus and scroll). */
  private highlight(): void {
    for (const turn of this.root.querySelectorAll<HTMLElement>(".turn")) {
      turn.classList.toggle("hot", this.hover.includes(Number(turn.dataset.turn)));
    }
  }

  private questionsView(): Child[] {
    const attempt = this.attempt!;
    if (attempt.stage !== "interview") {
      const what = attempt.stage === "finalizing" ? "Writing the final recipe…" : "Finding gaps in the recipe…";
      return [h("div", { class: "fld" }, h("h2", {}, what))];
    }
    const questions = attempt.questions!.questions;
    const views = questions.map((q, qi) => {
      const choose = (answer: Answer) => () => {
        this.answers[qi] = answer;
        this.render();
      };
      const current = this.answers[qi];
      const options = q.options.map((o, oi) => {
        const radio = h("input", { type: "radio", name: `q${qi}`, "data-key": `q${qi}-${oi}`, onchange: choose({ option: oi + 1 }) }) as HTMLInputElement;
        radio.checked = !!current && "option" in current && current.option === oi + 1;
        return h("label", {}, radio, h("span", {}, ...inline(o.label), q.recommended === oi + 1 ? h("span", { class: "sug" }, " suggested") : null, h("small", {}, ...inline(o.detail))));
      });
      const otherOn = !!current && "other" in current;
      const other = h("input", { type: "radio", name: `q${qi}`, "data-key": `q${qi}-other`, onchange: choose({ other: "" }) }) as HTMLInputElement;
      other.checked = otherOn;
      const otherText = otherOn
        ? (() => {
            const input = h("input", { type: "text", placeholder: "Say it in your words", "aria-label": "Other answer" }) as HTMLInputElement;
            input.value = (current as { other: string }).other;
            input.addEventListener("input", () => {
              this.answers[qi] = { other: input.value };
              this.updateFoot();
            });
            return input;
          })()
        : null;
      return h(
        "div",
        { class: "q", role: "radiogroup", "aria-label": q.text },
        h("h2", {}, ...inline(q.text), q.topic === "gates" ? h("span", { class: "req" }, " required") : null),
        h("div", { class: "opts" }, ...options, h("label", {}, other, h("span", {}, "Other")), otherText),
      );
    });
    const never = h("input", { type: "text", id: "never", "aria-label": "Anything it must never do?" }) as HTMLInputElement;
    never.value = this.never;
    never.addEventListener("input", () => (this.never = never.value));
    return [
      ...views,
      h("div", { class: "q" }, h("h2", {}, "Anything it must never do? ", h("span", { class: "sug" }, "optional")), h("p", {}, "Turned into blocked commands and paths."), never),
    ];
  }

  /** Step 4: only the name and the look. Everything it will do comes next. */
  private lookView(): Child[] {
    const name = h("input", { type: "text", id: "tname", maxlength: "64", "aria-label": "Name" }) as HTMLInputElement;
    name.value = this.name;
    name.addEventListener("input", () => {
      this.name = name.value;
      this.updateFoot();
    });
    name.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && NAME.test(this.name.trim())) this.toReview();
    });
    return [
      h(
        "div",
        { class: "look" },
        h("div", {}, h("div", { class: "stage", id: "preview" }, svg(drawn(this.look)))),
        h(
          "div",
          { class: "picks" },
          h("div", { class: "pk" }, h("h3", {}, "Name"), name, h("p", { class: "hint" }, "Also its slash command, so lowercase words joined by hyphens.")),
          ...lookPicks(this.look, (look) => {
            this.look = look;
            this.render();
          }),
        ),
      ),
    ];
  }

  private toReview(): void {
    this.step = 4;
    this.render();
    this.root.querySelector(".pbody")?.scrollTo(0, 0);
  }

  /** The Review choice, or what the session did until the user picks. */
  private browserActions(): "ask" | "allow" {
    return this.actions ?? (this.attempt?.browser.acted ? "allow" : "ask");
  }

  /** Step 5: who it is, then everything you're agreeing to, before it hatches. */
  private reviewView(): Child[] {
    const final = this.attempt!.final!;
    const name = this.name.trim();
    const sites = this.attempt!.browser.sites;
    const policy = h(
      "table",
      { class: "kv" },
      h(
        "tbody",
        {},
        h("tr", {}, h("td", {}, "Steps"), h("td", {}, h("ol", { class: "assume" }, ...final.steps.map((s) => h("li", {}, ...inline(s.text)))))),
        h("tr", {}, h("td", {}, "Rules"), h("td", {}, final.rules.length ? h("ul", { class: "assume" }, ...final.rules.map((r) => h("li", {}, ...inline(r.text)))) : "—")),
        h("tr", {}, h("td", {}, "Inputs"), h("td", { class: "mono" }, final.inputs.map((i) => `{${i.name}} = ${i.default}`).join(", ") || "—")),
        h("tr", {}, h("td", {}, "Done when"), h("td", {}, ...inline(final.done_when))),
        // A repository is the usual place and goes unsaid.
        this.attempt?.place === "folder"
          ? h("tr", { id: "place" }, h("td", {}, "Works in"), h("td", {}, "A folder you pick when you run it. The session wasn't in a git repository, so runs don't use git."))
          : null,
      ),
    );
    return [
      h(
        "div",
        { class: "review-head" },
        svg(drawn(this.look)),
        h(
          "div",
          { class: "who" },
          h("h2", {}, name),
          h("p", {}, final.description),
          h("button", { class: "link", type: "button", id: "change-look", onclick: () => ((this.step = 3), this.render()) }, "Change name or look"),
        ),
      ),
      h("hr", { class: "review-rule" }),
      this.changesView(),
      // What it may do first (learned from the session or the interview),
      // then what it does.
      h(
        "div",
        { class: "fld" },
        h("h2", {}, "Permissions"),
        permissionsTable(
          { ...final, place: this.attempt?.place, tools: sites.length ? { browser: { sites, actions: this.browserActions() } } : {} },
          this.attempt?.allowed ?? [],
          this.attempt?.mode ?? null,
        ),
      ),
      // Used the browser but went to no site: its runs won't have one.
      this.attempt?.browser.used && !sites.length
        ? h("p", { class: "flat warn", id: "browser-no-sites" }, "This session used your browser but didn't go to any site, so its runs won't have the browser. Add the sites on its page after hatching.")
        : null,
      sites.length
        ? h(
            "div",
            { class: "fld", id: "browser-actions" },
            h("h2", {}, "In your browser"),
            h(
              "p",
              {},
              this.attempt!.browser.acted
                ? "Your session clicked, typed or ran scripts on these sites without asking, so its runs can too. Going to other sites still asks."
                : "Your session only went to these sites and read them. Going to other sites asks either way.",
            ),
            h(
              "div",
              { class: "opts", role: "radiogroup", "aria-label": "Clicks, typing and scripts" },
              ...(
                [
                  ["allow", "Allow clicks, typing and scripts on these sites"],
                  ["ask", "Ask before clicks, typing and scripts"],
                ] as const
              ).map(([value, label]) =>
                h(
                  "label",
                  {},
                  Object.assign(
                    h("input", {
                      type: "radio",
                      name: "browser-actions",
                      value,
                      onchange: () => {
                        this.actions = value;
                        this.render();
                      },
                    }),
                    { checked: this.browserActions() === value },
                  ),
                  h("span", {}, label),
                ),
              ),
            ),
            h("p", { class: "flat c2", id: "browser-note" }, "It uses your browser, so it runs only when you start it, for now."),
          )
        : null,
      h("div", { class: "fld" }, h("h2", {}, "What it will do"), h("p", {}, "The recipe with your answers applied."), policy),
      this.attempt?.gh_writes?.length
        ? h(
            "p",
            { class: "flat warn", id: "gh-writes" },
            ...inline(`A run can only read with gh, so it would stop at ${this.attempt.gh_writes.map((c) => `\`${c}\``).join(", ")}. It still works as a skill you run yourself.`),
          )
        : null,
      final.assumed.length ? h("div", { class: "fld" }, h("h2", {}, "Assumed, not asked"), h("ul", { class: "assume" }, ...final.assumed.map((a) => h("li", {}, ...inline(a))))) : null,
    ];
  }

  /** What pass 3 changed against the recipe you reviewed, so nothing it undid goes unseen. */
  private changesView(): HTMLElement | null {
    const changes = this.attempt?.changes ?? [];
    if (changes.length === 0) return null;
    const line = (c: Change): string => {
      switch (c.kind) {
        case "step_added": return `+ Step: ${c.text}`;
        case "step_removed": return `− Step: ${c.text}`;
        case "rule_added": return `+ Rule: ${c.text}`;
        case "rule_removed": return `− Rule: ${c.text}`;
        case "checkpoint_added": return `+ Checks in before: ${c.before.join(", ")}`;
        case "checkpoint_removed": return `− Checks in before: ${c.before.join(", ")}`;
        case "input_added": return `+ Input {${c.name}} = ${c.default}`;
        case "input_removed": return `− Input {${c.name}}`;
        case "input_default_changed": return `~ Input {${c.name}}: ${c.from} → ${c.to}`;
        case "never_command_added": return `+ Never run: ${c.pattern}`;
        case "never_command_removed": return `− Never run: ${c.pattern}`;
        case "never_path_added": return `+ Never edit: ${c.pattern}`;
        case "never_path_removed": return `− Never edit: ${c.pattern}`;
        case "steps_reordered": return `~ Steps put back in a different order: ${c.after.join(" → ")}`;
        case "checkpoint_show_changed": return `~ Before ${c.before.join(", ")}: shows the ${c.to} instead of the ${c.from}`;
        case "done_when_changed": return `~ Done when: ${c.to}`;
        case "step_changed": return `~ Step: ${c.to} (was: ${c.from})`;
        case "publish_changed": return `~ Publishes: ${c.to === "branch" ? "straight onto the branch it started from" : "as a draft pull request"}`;
      }
    };
    // Folded: everything it will do is just below, with the changes in.
    return h(
      "details",
      { class: "fld changes" },
      h("summary", {}, `Your answers changed ${changes.length === 1 ? "1 thing" : `${changes.length} things`} in the recipe you reviewed`),
      h("p", {}, "Reworded steps show as removed and added."),
      h("ul", { class: "assume" }, ...changes.map((c) => h("li", {}, ...inline(line(c))))),
    );
  }

  private hatchingView(): Child[] {
    const cls = this.eggState === "egg" ? "wob" : this.eggState === "hatched" ? "pop" : "";
    return [h("div", { class: "hatchstage" }, svg(drawn(this.look, this.eggState, cls)), h("p", {}, this.eggState === "hatched" ? `Hello, ${this.name}.` : "Hatching…"))];
  }

  private bornView(): Child[] {
    const final = this.attempt?.final;
    const installed = this.attempt?.installed;
    return [
      h("div", { class: "born" }, svg(drawn(this.look)), h("div", {}, h("h2", {}, installed?.name ?? this.name), h("p", {}, final?.description ?? ""))),
      h(
        "table",
        { class: "kv" },
        h(
          "tbody",
          {},
          h("tr", {}, h("td", {}, "Starts"), h("td", {}, `When you run it: /${installed?.name ?? this.name} in Claude Code.`)),
          h("tr", {}, h("td", {}, "Steps"), h("td", {}, [count(final?.steps.length, "step"), count(final?.rules.length, "rule"), count(final?.checkpoints.length, "checkpoint")].join(", "))),
          h("tr", {}, h("td", {}, "Saved"), h("td", {}, installed?.spec ?? "")),
          this.attempt?.cost_usd != null ? h("tr", { id: "hatch-cost" }, h("td", {}, "Cost"), h("td", {}, `${dollars(this.attempt.cost_usd)} to hatch, at API prices`)) : null,
        ),
      ),
    ];
  }

  private footView(): HTMLElement {
    const attempt = this.attempt;
    const failed = attempt?.error && attempt.running === null ? attempt.error.message : null;
    const message = this.error ?? failed;
    const note = message
      ? h("span", { class: "note bad", role: "alert" }, message)
      : h("span", { class: "note" }, this.noteText());
    const buttons: Child[] = [];
    if (failed && !this.error) buttons.push(h("button", { class: "btn", type: "button", onclick: () => this.retry() }, "Try again"));
    if (attempt?.running) buttons.push(h("button", { class: "btn", type: "button", onclick: () => this.cancel() }, "Cancel"));
    if (this.phase === "born") {
      const name = attempt?.installed?.name ?? this.name;
      buttons.push(
        h("button", { class: "btn", type: "button", onclick: () => this.close() }, "Done"),
        // The first run, on the same project, while the session is fresh in mind.
        h("button", { class: "btn primary", type: "button", id: "test-run", onclick: () => this.testRun(name) }, "Test run"),
      );
    }
    else if (this.phase === "steps") {
      const [label, action, ready] = this.primary();
      if (this.step >= 1) buttons.push(h("button", { class: "btn", type: "button", id: "back", disabled: !this.canGoBack(this.step - 1), onclick: () => this.goBack(this.step - 1) }, "Back"));
      buttons.push(h("button", { class: this.step === 4 ? "btn hatch-full" : "btn primary", type: "button", id: "next", disabled: !ready || this.busy, onclick: action }, label));
    }
    return h("div", { class: "pfoot" }, note, ...buttons);
  }

  /** Re-renders just the footer, so typing doesn't lose focus. */
  private updateFoot(): void {
    this.root.querySelector(".pfoot")?.replaceWith(this.footView());
  }

  private noteText(): string {
    const attempt = this.attempt;
    if (this.phase === "born") return "Saved under ~/.tasklings and installed as a Claude Code skill.";
    if (this.phase === "hatching") return "Writing files…";
    if (this.step === 0) {
      if (this.badRange.size || this.from > this.to) return `Pick turns between 1 and ${this.detail.turns.length}, the first no later than the last.`;
      if (this.attempt) return this.unchanged() ? "Continue goes back to the recipe as you left it." : "Claude will draft the recipe again from this, and your edits to it go.";
      return "Claude reads these turns, with their commands and results. Nothing is sent until you continue.";
    }
    if (this.step === 1) {
      if (!attempt || attempt.stage === "drafting") return "Reading the session…";
      const kept = this.rows.filter((r) => r.on).length;
      return `${kept} of ${this.rows.length} steps kept · ${count(this.inputs.length, "input")}`;
    }
    if (this.step === 2) {
      if (attempt?.stage !== "interview") return "One moment…";
      return this.answersComplete() ? "Run it by hand until it has 3 clean runs." : "Answer each question to continue.";
    }
    if (this.step === 3) return NAME.test(this.name.trim()) ? "Next, a look at everything before it hatches." : "Pick a name: lowercase letters, numbers and hyphens.";
    return "Hatching writes taskling.toml and a Claude Code skill.";
  }

  private primary(): [string, () => void, boolean] {
    const attempt = this.attempt;
    if (this.step === 0) {
      const ok = this.badRange.size === 0 && this.from <= this.to;
      const label = this.from === this.to ? `Read turn ${this.from}` : `Read turns ${this.from}–${this.to}`;
      if (this.attempt && this.unchanged()) return ["Continue", () => this.start(), true];
      return [ok ? label : "Read turns", () => this.start(), ok];
    }
    if (this.step === 1) {
      const ready = attempt?.stage === "review" && attempt.running === null && this.rows.some((r) => r.on);
      return ["Continue", () => this.toQuestions(), ready];
    }
    if (this.step === 2) {
      const ready = attempt?.stage === "interview" && attempt.running === null && this.answersComplete();
      return ["Continue", () => this.submitAnswers(), ready];
    }
    const named = NAME.test(this.name.trim());
    if (this.step === 3) return ["Continue", () => this.toReview(), attempt?.stage === "naming" && named];
    return [`Hatch ${this.name.trim() || "taskling"}`, () => this.hatch(), attempt?.stage === "naming" && named];
  }
}
