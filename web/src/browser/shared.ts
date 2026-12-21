// Looking over a recipe a repository shares, before adding it. Someone else
// wrote it, so everything it says and may do is on the page, and what's added
// is exactly that text.

import { defaultLook, safeLook } from "../common/mascot.js";
import type { Methods } from "../common/protocol.js";
import { h } from "./elements.js";
import type { Child } from "./elements.js";
import { mascot } from "./look.js";
import { inline } from "./prose.js";
import { diffBlock, field, inputHint, modelName, permissionsTable, SECTION } from "./taskling.js";

type Got = Methods["share.get"]["result"];

/** The last part of a path. */
export function folderName(path: string): string {
  return path.split("/").filter(Boolean).pop() ?? path;
}

export function sharedView(got: Got, state: { adding: boolean; error: string | null }, act: { add(): void; cancel(): void }): HTMLElement {
  const t = got.taskling;
  const update = got.current;
  const section = (title: string, ...children: Child[]) => h("section", {}, h("h2", {}, title), ...children);
  const list = (items: string[]) => h("ul", { class: "plain" }, ...items.map((text) => h("li", {}, h("span", {}, ...inline(text)))));
  const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);
  return h(
    "div",
    { class: "detail", id: "shared" },
    h(
      "div",
      { class: "dhead" },
      mascot(t.look ? safeLook(t.look, defaultLook(t.name)) : defaultLook(t.name), "big"),
      h(
        "div",
        {},
        h("h1", {}, t.name),
        h("p", {}, t.description),
        h("p", { class: "c2" }, "Shared in ", h("span", { class: "mono" }, got.repo), " by someone who can change that repository. Its runs work as you, so read it before you add it."),
        h(
          "div",
          { class: "acts" },
          h("button", { class: "btn primary", type: "button", id: "shared-add", disabled: state.adding, onclick: act.add }, update ? "Update mine" : "Add to my tasklings"),
          h("button", { class: "btn", type: "button", onclick: act.cancel }, "Not now"),
        ),
        update?.edited ? h("p", { class: "note warn", id: "shared-edited" }, "You've changed your copy too. Updating replaces your changes; they stay in its History.") : null,
        state.error ? h("p", { class: "note bad", role: "alert" }, state.error) : null,
      ),
    ),
    update
      ? h("section", { id: "shared-changes" }, h("h2", {}, "What changes"), ...got.changes.flatMap((s) => [h("p", { class: "flat c2" }, capital(SECTION[s])), diffBlock(field(update.taskling, s), field(t, s))]))
      : null,
    section("Steps", h("ol", { class: "steps" }, ...t.steps.map((step) => h("li", {}, h("span", {}, ...inline(step)))))),
    section("Done when", h("p", { class: "flat" }, ...inline(t.done_when))),
    t.rules?.length ? section("Rules", list(t.rules.map((r) => r.text))) : null,
    t.inputs?.length ? section("Inputs", h("ul", { class: "plain" }, ...t.inputs.map((i) => h("li", {}, h("span", { class: "mono" }, `{${i.name}}`), h("span", { class: "c3" }, ` ${inputHint(i)}`))))) : null,
    got.gh_writes.length ? h("p", { class: "flat warn" }, ...inline(`A run can only read with gh, so it would stop at ${got.gh_writes.map((c) => `\`${c}\``).join(", ")}.`)) : null,
    section(
      "Permissions",
      permissionsTable(t, got.allowed, got.mode),
      // The skill itself, in the user's own sessions, pre-approves these too.
      t.tools.allow.length ? h("p", { class: "flat c2" }, `What's pre-approved also applies when you use /${t.name} in Claude Code.`) : null,
    ),
    t.model ? section("Model", h("p", { class: "flat" }, modelName(t.model))) : null,
    t.assumed?.length ? section("Assumed, not asked", h("ul", { class: "assume" }, ...t.assumed.map((a) => h("li", {}, ...inline(a))))) : null,
  );
}
