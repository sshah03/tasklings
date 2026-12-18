// The look picker (creature, body, shell, pattern, eyes), shared by the hatch
// flow's last step and a taskling's Change look.

import { drawn, EYES, PALETTE, PATTERNS, safeLook, SPECIES } from "../common/mascot.js";
import type { Look } from "../common/mascot.js";
import { h, svg } from "./elements.js";

/** A taskling's mascot where the app shows it (sidebar, library, its page);
 * with mascots off in Settings, CSS shows a dot in its body colour instead.
 * (`look` has been through `safeLook`, so its colour is one of ours.) */
export function mascot(look: Look, cls: string): HTMLElement {
  const holder = h("span", { class: `m ${cls}`, style: `--dot:${look.body}` });
  // A sidebar or table row gets the miniature, drawn for its size.
  holder.innerHTML = drawn(look, "hatched", "", cls === "mini");
  return holder;
}

export function lookPicks(look: Look, change: (look: Look) => void): HTMLElement[] {
  const set = (patch: Partial<Look>) => () => change(safeLook({ ...look, ...patch }, look));
  const pressed = (on: boolean) => (on ? "true" : "false");
  const tiles = (items: HTMLElement[]) => h("div", { class: "tiles" }, ...items);
  const swatches = (part: "body" | "shell", other: string) =>
    h(
      "div",
      { class: "sw" },
      ...PALETTE.map(([label, c]) =>
        h("button", {
          type: "button",
          title: label,
          "data-key": `${part}-${c}`,
          "aria-label": `${label} ${part}`,
          "aria-pressed": pressed(look[part] === c),
          disabled: other === c,
          style: `background:${c}`,
          onclick: set({ [part]: c }),
        }),
      ),
    );
  return [
    h("div", { class: "pk" }, h("h3", {}, "Creature"), tiles(SPECIES.map(([k, label]) => h("button", { type: "button", title: label, "data-key": `sp-${k}`, "aria-label": label, "aria-pressed": pressed(look.species === k), onclick: set({ species: k }) }, svg(drawn({ ...look, species: k })))))),
    h("div", { class: "pk" }, h("h3", {}, "Body"), swatches("body", look.shell)),
    h("div", { class: "pk" }, h("h3", {}, "Shell"), swatches("shell", look.body)),
    h("div", { class: "pk" }, h("h3", {}, "Shell pattern"), tiles(PATTERNS.map(([p, label]) => h("button", { type: "button", title: label, "data-key": `pat-${p}`, "aria-label": label, "aria-pressed": pressed(look.pattern === p), onclick: set({ pattern: p }) }, svg(drawn({ ...look, pattern: p }, "egg")))))),
    h("div", { class: "pk" }, h("h3", {}, "Eyes"), h("div", { class: "seg" }, ...EYES.map(([e, label]) => h("button", { type: "button", "data-key": `eyes-${e}`, "aria-pressed": pressed(look.eyes === e), onclick: set({ eyes: e }) }, label)))),
  ];
}
