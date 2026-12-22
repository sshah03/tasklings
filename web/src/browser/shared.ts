// Looking over a recipe a repository shares, before adding it. Someone else
// wrote it, so everything it says and may do is on the page, and what's added
// is exactly that text.

import { defaultLook, safeLook } from "../common/mascot.js";
import type { Methods } from "../common/protocol.js";
import { h, sentence } from "./elements.js";
import { mascot } from "./look.js";
import { bullets, capital, diffBlock, field, ghWrites, permissionsTable, recipeBody, SECTION } from "./taskling.js";

type Got = Methods["share.get"]["result"];

/** The last part of a path. */
export function folderName(path: string): string {
  return path.split("/").filter(Boolean).pop() ?? path;
}

export function sharedView(got: Got, state: { adding: boolean; error: string | null }, act: { add(): void; cancel(): void }): HTMLElement {
  const t = got.taskling;
  const update = got.current;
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
        h("p", { class: "note" }, "From ", h("span", { class: "mono" }, got.repo), ". Anyone who can push there can change it."),
      ),
    ),
    update?.edited ? h("p", { class: "flat warn", id: "shared-edited" }, "Your copy has edits of its own. Updating replaces them, and your version stays in History.") : null,
    update
      ? h("section", { id: "shared-changes" }, h("h2", {}, "Changes"), ...got.changes.flatMap((s) => [h("p", { class: "flat c2" }, capital(SECTION[s])), diffBlock(field(update.taskling, s), field(t, s))]))
      : null,
    h(
      "section",
      {},
      h("h2", {}, "Permissions"),
      permissionsTable(t, got.allowed, got.mode),
      // The skill itself, in the user's own sessions, pre-approves tools too.
      t.tools.allow.length ? h("p", { class: "flat c2 under" }, `The skill it installs, /${t.name}, also pre-approves tools when you use it in Claude Code yourself.`) : null,
    ),
    ghWrites(got.gh_writes, ""),
    ...recipeBody(t),
    t.assumed?.length ? h("section", {}, h("h2", {}, "Assumptions"), bullets(t.assumed)) : null,
    state.error ? h("p", { class: "note bad", role: "alert" }, sentence(state.error, t.name)) : null,
    // After everything it says and may do.
    h(
      "div",
      { class: "pfoot" },
      h("span", { class: "grow" }),
      h("button", { class: "btn", type: "button", onclick: act.cancel }, "Cancel"),
      h("button", { class: "btn primary", type: "button", id: "shared-add", disabled: state.adding, onclick: act.add }, update ? "Update" : "Add"),
    ),
  );
}
