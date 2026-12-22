// Text a model or a file wrote, with its Markdown marks shown as elements.

import { h } from "./elements.js";
import type { Child } from "./elements.js";

/** Text with `code`, **bold** and [links](https://…) as elements: never
 * parsed as HTML. Link text excludes `[`, which keeps the match linear on a
 * line of brackets. A link to this page's own origin stays text: in the
 * app it would replace the app. A link to a file shows as its name, with the
 * path as its title: a web page can't open it. */
export function inline(text: string): Child[] {
  const out: Child[] = [];
  const token = /`([^`\n]+)`|\*\*([^*\n]+)\*\*|\[([^\][\n]+)\]\((https?:\/\/[^)\s]+)\)|\[([^\][\n]+)\]\(((?:file:|(?![a-z][\w+.-]*:))[^()\n]+)\)/gi;
  let last = 0;
  for (const m of text.matchAll(token)) {
    out.push(text.slice(last, m.index));
    if (m[1] !== undefined) out.push(h("code", {}, m[1]));
    else if (m[2] !== undefined) out.push(h("strong", {}, m[2]));
    else if (m[5] !== undefined) out.push(h("code", { title: m[6] ?? "" }, m[5].replaceAll("`", "")));
    else if (URL.canParse(m[4] ?? "") && new URL(m[4] ?? "").origin !== location.origin) out.push(h("a", { href: m[4] ?? "", target: "_blank", rel: "noopener" }, m[3] ?? ""));
    else out.push(m[0]);
    last = m.index + m[0].length;
  }
  out.push(text.slice(last));
  return out;
}

/** The cells of a Markdown table row (`| a | b |`), or null if it isn't one. */
function cells(line: string): string[] | null {
  const t = line.trim();
  if (!t.startsWith("|") || !t.endsWith("|") || t.length < 2) return null;
  return t.slice(1, -1).split("|").map((c) => c.trim());
}

/** An agent's reply or a Markdown file, as it reads: headings, lists,
 * tables, paragraphs and fenced code, with `inline` marks. Anything else
 * stays as written. */
export function prose(text: string): HTMLElement {
  const root = h("div", { class: "prose" });
  let list: HTMLElement | null = null;
  let para: string[] = [];
  const flush = () => {
    if (para.length) root.append(h("p", {}, ...inline(para.join("\n"))));
    para = [];
  };
  let fence: string[] | null = null;
  const lines = text.split("\n");
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i] ?? "";
    // A table: a header row, then a row of dashes, then its body rows.
    const head = fence ? null : cells(line);
    const rule = head && cells(lines[i + 1] ?? "");
    if (head && rule?.length === head.length && rule.every((c) => /^:?-+:?$/.test(c))) {
      flush();
      list = null;
      // `---:` right-aligns a column (numbers), `:---:` centres it.
      const align = rule.map((c) => (c.endsWith(":") ? (c.startsWith(":") ? "c" : "r") : null));
      const cell = (tag: string, k: number, text: string) => h(tag, align[k] ? { class: align[k] } : {}, ...inline(text));
      const body: HTMLElement[] = [];
      i += 2;
      for (let row = cells(lines[i] ?? ""); row; row = cells(lines[++i] ?? "")) {
        body.push(h("tr", {}, ...head.map((_, k) => cell("td", k, row?.[k] ?? ""))));
      }
      i--;
      root.append(h("table", {}, h("thead", {}, h("tr", {}, ...head.map((c, k) => cell("th", k, c)))), h("tbody", {}, ...body)));
      continue;
    }
    if (/^\s*```/.test(line)) {
      flush();
      list = null;
      if (fence) root.append(h("pre", {}, fence.join("\n")));
      fence = fence ? null : [];
      continue;
    }
    if (fence) {
      fence.push(line);
      continue;
    }
    const heading = /^(#{1,4})\s+(.*)$/.exec(line);
    const item = /^\s*(?:[-*]|(\d+)\.)\s+(.*)$/.exec(line);
    if (item) {
      flush();
      const kind = item[1] === undefined ? "ul" : "ol";
      if (list?.tagName.toLowerCase() !== kind) {
        list = h(kind, {});
        if (item[1] !== undefined) list.setAttribute("start", item[1]);
        root.append(list);
      }
      list.append(h("li", {}, ...inline(item[2] ?? "")));
      continue;
    }
    list = null;
    if (heading) {
      flush();
      root.append(h("h4", {}, ...inline(heading[2] ?? "")));
    } else if (!line.trim()) flush();
    else para.push(line);
  }
  flush();
  if (fence) root.append(h("pre", {}, fence.join("\n")));
  return root;
}
