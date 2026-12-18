// Taskling mascots, drawn style: flat vector, one ink line, no filters.
// Ported from the approved mock. Pure: returns SVG markup and never touches
// the DOM. Every look value is checked against the fixed lists below before
// it reaches markup, so a look read from a taskling.toml can't inject anything.

export type Species = "chick" | "bun" | "moth" | "frog" | "sprout" | "bat";
export type Pattern = "plain" | "speckle" | "stripes" | "zigzag" | "dots" | "band" | "hatch";
export type Eyes = "dot" | "round" | "sleepy" | "wink";
export type EggState = "egg" | "crack" | "hatched";

export interface Look {
  species: Species;
  body: string;
  shell: string;
  pattern: Pattern;
  eyes: Eyes;
}

const INK = "#1E1D1B";
const LEAF = "#6C8C4C";

export const PALETTE: readonly [string, string][] = [
  ["Bone", "#F0ECE2"],
  ["Yellow", "#E2B13C"],
  ["Orange", "#D9783A"],
  ["Red", "#C0463A"],
  ["Pink", "#D98AA0"],
  ["Green", "#6C8C4C"],
  ["Teal", "#3E8E86"],
  ["Blue", "#6D9BC8"],
  ["Navy", "#3F5170"],
  ["Brown", "#8C6142"],
];
export const PATTERNS: readonly [Pattern, string][] = [
  ["plain", "Plain"],
  ["speckle", "Speckle"],
  ["stripes", "Stripes"],
  ["zigzag", "Zigzag"],
  ["dots", "Dots"],
  ["band", "Band"],
  ["hatch", "Hatch"],
];
export const EYES: readonly [Eyes, string][] = [
  ["dot", "Dot"],
  ["round", "Round"],
  ["sleepy", "Sleepy"],
  ["wink", "Wink"],
];
export const SPECIES: readonly [Species, string][] = [
  ["chick", "Chick"],
  ["bun", "Bun"],
  ["moth", "Moth"],
  ["frog", "Frog"],
  ["sprout", "Sprout"],
  ["bat", "Bat"],
];

const has = <T extends string>(list: readonly [T, string][], value: string): value is T =>
  list.some(([key]) => key === value);
const isColor = (value: string) => PALETTE.some(([, c]) => c.toLowerCase() === value.toLowerCase());

/** A look with every field from the fixed lists; anything else falls back. */
export function safeLook(look: Partial<Record<keyof Look, string>>, fallback: Look): Look {
  return {
    species: has(SPECIES, look.species ?? "") ? (look.species as Species) : fallback.species,
    body: isColor(look.body ?? "") ? look.body! : fallback.body,
    shell: isColor(look.shell ?? "") ? look.shell! : fallback.shell,
    pattern: has(PATTERNS, look.pattern ?? "") ? (look.pattern as Pattern) : fallback.pattern,
    eyes: has(EYES, look.eyes ?? "") ? (look.eyes as Eyes) : fallback.eyes,
  };
}

// --- colour helpers ---
function rgb(hex: string): number[] {
  const h = hex.replace("#", "");
  return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16));
}
function mix(a: string, t: number, b: string): string {
  const x = rgb(a);
  const y = rgb(b);
  return "#" + x.map((v, i) => Math.round(v + (y[i]! - v) * t).toString(16).padStart(2, "0")).join("");
}
function luminance(hex: string): number {
  const v = rgb(hex).map((x) => {
    const c = x / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * v[0]! + 0.7152 * v[1]! + 0.0722 * v[2]!;
}

function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi! + 0.05) / (lo! + 0.05);
}

// --- shapes ---
const EGG = "M60 16 C86 16 100 60 100 88 C100 116 82 134 60 134 C38 134 20 116 20 88 C20 60 34 16 60 16 Z";
// The two pieces of a hatched shell as closed paths, so each is drawn with
// one stroke and round joins (clipping the egg's outline left splinters at
// the tips). The teeth are a little uneven on purpose; the ends are where
// each zigzag meets EGG, worked out once and written down.
const LOW_EDGE = "M20.1 91.3 L22 90 L31 100 L43 89 L54 100 L66 90 L77 101 L88 89 L98 100 L98.9 99.4";
const LOW = `${LOW_EDGE} C94.8 120.8 78.8 134.0 60.0 134.0 C38.9 134.0 21.4 117.4 20.1 91.3Z`;
const CAP_EDGE = "M28.4 45.8 L33 50 L44 39 L55 50 L66 40 L76 51 L88 40 L90.0 42.0";
const CAP = `${CAP_EDGE} C83.2 27.2 73.1 16.0 60.0 16.0 C45.7 16.0 35.1 29.2 28.4 45.8Z`;
const SW = 2.6;
/** How much heavier lines are in the miniature (the sidebar draws it about
 * 24px wide, where a 2.6 line would be under half a pixel). */
const MINI = 1.75;
const CREAM = "#F7F6F2";

/** Lines at one weight: `k` 1 for the full drawing, `MINI` for the small one. */
interface Pen {
  k: number;
  line(d: string, w?: number, c?: string): string;
  union(shapes: string, fill: string): string;
}
function pen(k: number): Pen {
  const w = (x: number) => +(x * k).toFixed(2);
  return {
    k,
    line: (d, lw = SW, c = "currentColor") =>
      `<path d="${d}" fill="none" stroke="${c}" stroke-width="${w(lw)}" stroke-linecap="round" stroke-linejoin="round"/>`,
    union: (shapes, fill) =>
      `<g fill="currentColor" stroke="currentColor" stroke-width="${w(SW * 2)}" stroke-linejoin="round">${shapes}</g><g fill="${fill}">${shapes}</g>`,
  };
}
const flip = (s: string) => `<g transform="translate(120,0) scale(-1,1)">${s}</g>`;
/** Ink that reads on `fill`: dark on pale fills, cream on dark ones. */
const inkOn = (fill: string) => (luminance(fill) < 0.2 ? CREAM : INK);

function scallop(cx: number, cy: number, r: number, n: number, b: number): string {
  let d = "";
  for (let i = 0; i <= n; i++) {
    const a = -Math.PI / 2 + (i * 2 * Math.PI) / n;
    const x = cx + r * Math.cos(a);
    const y = cy + r * Math.sin(a);
    if (!i) {
      d += `M${x.toFixed(1)} ${y.toFixed(1)}`;
      continue;
    }
    const m = a - Math.PI / n;
    d += ` Q${(cx + (r + b) * Math.cos(m)).toFixed(1)} ${(cy + (r + b) * Math.sin(m)).toFixed(1)} ${x.toFixed(1)} ${y.toFixed(1)}`;
  }
  return d + "Z";
}
const MOTH_BODY = scallop(60, 82, 26, 10, 6);

// Placed by hand where the shell survives hatching: the cap (y 16–50) and
// the lower piece (y 90–134); the middle shows only on a whole egg.
const SPECKLES: readonly [number, number, number][] = [
  [44, 28, 2.4], [62, 23, 3], [76, 34, 2], [38, 42, 3.2], [58, 40, 2.2],
  [46, 62, 2.6], [70, 70, 3.2], [34, 78, 2.2],
  [30, 104, 2.6], [48, 112, 3.4], [68, 108, 2.2], [86, 112, 3], [40, 124, 2.2], [60, 126, 3.2], [78, 124, 2.4], [92, 100, 2],
];

function pattern(p: Pattern, c: string, pen: Pen): string {
  let s = "";
  if (p === "speckle") for (const [x, y, r] of SPECKLES) s += `<circle cx="${x}" cy="${y}" r="${r}" fill="${c}"/>`;
  if (p === "stripes") {
    for (const [y, h] of [[30, 5], [64, 6], [105, 6], [119, 6]] as const) s += `<rect x="0" y="${y}" width="120" height="${h}" fill="${c}"/>`;
  }
  if (p === "zigzag") {
    const z = (y: number) => {
      let d = `M12 ${y}`;
      for (let x = 12, i = 0; x <= 110; x += 12, i++) d += ` L${x} ${y + (i % 2 ? -3 : 3)}`;
      return d;
    };
    s = pen.line(z(114), 4.5, c) + pen.line(z(32), 3.5, c);
  }
  if (p === "dots") {
    for (let r = 0; r < 7; r++) {
      for (let k = 0; k < 6; k++) s += `<circle cx="${18 + k * 18 + (r % 2 ? 9 : 0)}" cy="${26 + r * 18}" r="3.5" fill="${c}"/>`;
    }
  }
  if (p === "band") {
    for (let x = 14, i = 0; x < 106; x += 12, i++) s += `<rect x="${x}" y="${i % 2 ? 108 : 114}" width="6" height="6" fill="${c}"/>`;
    s += `<rect x="0" y="122" width="120" height="6" fill="${c}"/><rect x="0" y="28" width="120" height="6" fill="${c}"/>`;
  }
  if (p === "hatch") {
    for (const [x, y] of [[46, 32], [50, 116], [80, 110]] as const) {
      for (const j of [0, 6]) s += pen.line(`M${x - 3 + j} ${y + 5} L${x + 1 + j} ${y - 5}`, 3.5, c);
    }
  }
  return s;
}

/** What a part is drawn with: the body colour and a darker shade of it,
 * the pen, the ink that reads on the body and on the shell, whether it's
 * the miniature, and this drawing's id prefix. */
interface Ctx {
  c: string;
  d: string;
  pen: Pen;
  mini: boolean;
  ink: string;
  shellInk: string;
  u: string;
}
type Part = (k: Ctx) => string;
/** A species: where its head and eyes sit, and its parts in drawing order.
 * `through` comes out through the cap and is drawn in the cap's own
 * coordinates (the egg's, before it's tilted and shrunk onto the head). */
interface Creature {
  head: number;
  eye: [number, number];
  mouth?: string;
  body: () => string;
  back?: Part;
  face?: Part;
  front?: Part;
  /** Between the body and the lower shell: what comes out over its rim. */
  under?: Part;
  through?: Part;
  top?: Part;
  /** Where the cap sits, when not the usual tilt: [x, y, degrees, scale]. */
  cap?: [number, number, number, number];
  /** Circles (egg coordinates, as [x, y, r]) the cap goes behind, so it's
   * wedged between parts of the body instead of lying over them. */
  capBehind?: [number, number, number][];
  /** Its own lower shell piece and broken edge, when not `LOW`. */
  low?: [string, string];
}

type Pt = [number, number];
const svgPath = (pts: Pt[]) => pts.map(([x, y], i) => `${i ? "L" : "M"}${x} ${y}`).join(" ");

/** A crack drawn on the shell, lighter than an edge. */
const crack = (k: Ctx, pts: Pt[], w = 1.8) =>
  `<path d="${svgPath(pts)}" fill="none" stroke="${k.shellInk}" stroke-width="${+(w * k.pen.k).toFixed(2)}" stroke-linecap="round" stroke-linejoin="round"/>`;

/** An ear narrowing to its root at (x, y), `len` long, leaning `deg`. */
const taper = (x: number, y: number, deg: number, len: number) =>
  `<path transform="translate(${x} ${y}) rotate(${deg})" d="M-3.5 4 C-5 -8 -10 ${-0.5 * len} -7.5 ${-0.8 * len} C-6 ${-len - 1} 6 ${-len - 1} 7.5 ${-0.8 * len} C10 ${-0.5 * len} 5 -8 3.5 4 Z"/>`;

// The bat's lower shell: its sides break away lower than the egg's, so the
// wings come out over the rim from inside (drawn behind it).
const BAT_LOW_EDGE = "M24 108 L30 100 L40 89 L51 100 L61 90 L70 99 L80 89 L90 100 L96 108";
const BAT_LOW = `${BAT_LOW_EDGE} C90 124 76 134 60 134 C44 134 30 124 24 108Z`;

const CREATURES: Record<Species, Creature> = {
  chick: {
    head: 50,
    eye: [11, 76],
    body: () => `<ellipse cx="60" cy="80" rx="28" ry="30"/>`,
    face: (k) => `<path d="M55 84 L65 84 L60 90 Z" fill="${k.d}" stroke="${k.ink}" stroke-width="${2.2 * k.pen.k}" stroke-linejoin="round"/>`,
    front: (k) =>
      k.pen.union(
        `<ellipse cx="34" cy="96" rx="9" ry="5.5" transform="rotate(-20 34 96)"/><ellipse cx="86" cy="96" rx="9" ry="5.5" transform="rotate(20 86 96)"/>`,
        k.c,
      ),
  },
  bun: {
    head: 56,
    eye: [10, 80],
    body: () => `<ellipse cx="60" cy="82" rx="26" ry="26"/>`,
    // Ears up through one solid cap: each stands in a small V-shaped split
    // it has wedged open, with a short crack running on below. Each V ends
    // just past the outer edge of its ear's outline (worked out from the
    // ear's shape), so the outline always ends inside the split rather
    // than being cut off on the cap; kept within the cap, so an outer end
    // stops at the cap's outline instead of poking past it. The cap stays
    // in one piece.
    through: (k) => {
      const lipL: Pt[] = [[39.7, 25.6], [50, 33], [57, 28]];
      const lipR: Pt[] = [[63.5, 28], [70.5, 32.5], [80.9, 25]];
      const id = `ea${k.u}`;
      return (
        `<clipPath id="${id}"><path d="${svgPath([...lipL, ...lipR, [130, 25], [130, -80], [-10, -80], [-10, 25.6]])}Z"/></clipPath>` +
        `<g clip-path="url(#${id})">${k.pen.union(taper(50, 31, -13, 42) + taper(70.5, 30, 15, 44), k.c)}</g>` +
        `<g clip-path="url(#c${k.u})">${k.pen.line(svgPath(lipL), SW, k.shellInk)}${k.pen.line(svgPath(lipR), SW, k.shellInk)}</g>` +
        (k.mini ? "" : crack(k, [[50, 33], [48.8, 36.5]], 2.1) + crack(k, [[70.5, 32.5], [72, 35], [71, 37.5]], 2.1))
      );
    },
    // Nearly full size and low on the head, so it's worn, not perched.
    cap: [1, 13, -8, 0.92],
  },
  moth: {
    head: 52,
    eye: [10, 78],
    back: (k) =>
      k.pen.union(
        `<path d="M42 74 C28 50 10 52 11 67 C12 82 26 94 42 90 Z"/><path d="M78 74 C92 50 110 52 109 67 C108 82 94 94 78 90 Z"/>`,
        k.d,
      ),
    body: () => `<path d="${MOTH_BODY}"/>`,
    // Antennae poke through the cap, each from a small split in it.
    through: (k) => {
      const feeler = (x: number, y: number, tip: Pt, q: Pt) =>
        k.pen.line(`M${x} ${y} Q${q[0]} ${q[1]} ${tip[0]} ${tip[1]}`) +
        `<circle cx="${tip[0]}" cy="${tip[1]}" r="${3.6 * Math.min(k.pen.k, 1.3)}" fill="currentColor"/>`;
      return (
        (k.mini ? "" : crack(k, [[42, 34], [49, 31], [53, 35]], 2.1) + crack(k, [[66, 33], [71, 30], [76, 33], [79, 31]], 2.1)) +
        feeler(49, 31, [33, 2], [45, 12]) +
        feeler(71, 30, [98, 6], [80, 10])
      );
    },
  },
  frog: {
    head: 53,
    eye: [19, 71],
    mouth: "M46 84 Q60 92 74 84",
    // The brow between the eye bumps is filled, so the cap rests on it.
    body: () => `<ellipse cx="60" cy="88" rx="34" ry="22"/><circle cx="41" cy="69" r="12"/><circle cx="79" cy="69" r="12"/><ellipse cx="60" cy="66" rx="20" ry="11"/>`,
    // Full size, wedged behind the eye bumps, clear of the eyes.
    cap: [0, 14, -7, 0.9],
    capBehind: [[41, 69, 12], [79, 69, 12]],
  },
  sprout: {
    head: 54,
    eye: [10, 78],
    body: () => `<ellipse cx="60" cy="84" rx="24" ry="30"/>`,
    top: (k) => {
      const leaf = (d: string) => `<path d="${d}" fill="${LEAF}" stroke="currentColor" stroke-width="${2.6 * k.pen.k}" stroke-linejoin="round"/>`;
      // The stem starts inside the cap, so it grows from the head.
      return (
        k.pen.line("M61 40 Q59 24 62 12", 3.2) +
        leaf("M62 15 C70 4 83 6 85 10 C79 18 69 19 62 15 Z") +
        leaf("M61 20 C52 11 41 13 39 17 C45 24 55 24 61 20 Z")
      );
    },
  },
  bat: {
    head: 55,
    eye: [11, 78],
    body: () =>
      `<ellipse cx="60" cy="82" rx="27" ry="27"/><path d="M38 70 L30 46 L52 60 Z"/><path d="M82 70 L90 46 L68 60 Z"/>`,
    // Wings come out over the rim from inside, where the shell broke away
    // low at the sides; the shell hides their roots.
    under: (k) => {
      const wing = `<path d="M34 104 L47 96 C33 80 13 80 5 92 C10 97 11 103 9 108 Q16 103 23 111 Q25 103 30 100 Z"/>`;
      return k.pen.union(wing + flip(wing), k.d);
    },
    low: [BAT_LOW, BAT_LOW_EDGE],
  },
};

function eyes(kind: Eyes, [dx, y]: [number, number], e: string, pen: Pen, s: number): string {
  const l = 60 - dx;
  const r = 60 + dx;
  const dot = (x: number) => `<ellipse cx="${x}" cy="${y}" rx="${2.6 * s}" ry="${3.8 * s}" fill="${e}"/>`;
  const sleepy = (x: number) => pen.line(`M${x - 4 * s} ${y} Q${x} ${y + 5 * s} ${x + 4 * s} ${y}`, 2.8, e);
  if (kind === "round") return [l, r].map((x) => `<circle cx="${x}" cy="${y}" r="${4.8 * s}" fill="${e}"/>`).join("");
  if (kind === "sleepy") return sleepy(l) + sleepy(r);
  if (kind === "wink") return dot(l) + sleepy(r);
  return dot(l) + dot(r);
}

let nextId = 0;

/** The mascot as SVG markup, or its egg (`egg`, `crack`). `mini` is the
 * version for a sidebar row: heavier lines, bigger eyes, no shell pattern. */
export function drawn(look: Look, state: EggState = "hatched", cls = "", mini = false): string {
  const u = `v${++nextId}`;
  const p = pen(mini ? MINI : 1);
  const c = look.body;
  const d = mix(c, 0.3, INK);
  // Patterns go lighter on dark shells, darker on pale ones.
  const shade = luminance(look.shell) < 0.2 ? mix(look.shell, 0.3, CREAM) : mix(look.shell, 0.38, INK);
  // Lines inside the drawing: dark on a pale or mid shell (the dark theme's
  // pale outline would vanish there), else the theme's own ink, which
  // reads on dark shells in both themes.
  const shellInk = luminance(look.shell) < 0.2 ? "currentColor" : INK;
  const filled = (clip: string) =>
    `<g clip-path="url(#${clip}${u})"><path d="${EGG}" fill="${look.shell}"/>${mini ? "" : pattern(look.pattern, shade, p)}</g>`;
  const sp = CREATURES[look.species];
  const [low, lowEdge] = sp.low ?? [LOW, LOW_EDGE];
  const defs = `<defs><clipPath id="e${u}"><path d="${EGG}"/></clipPath><clipPath id="l${u}"><path d="${low}"/></clipPath><clipPath id="c${u}"><path d="${CAP}"/></clipPath></defs>`;
  const open = `<svg class="mascot drawn ${cls}" viewBox="0 0 120 140" aria-hidden="true">${defs}`;
  if (state !== "hatched") {
    // The crack is where it will break, so it carries over when it opens.
    const crack = state === "crack" ? p.line(LOW_EDGE, 2.4, shellInk) : "";
    return `${open}${filled("e")}${p.line(EGG)}${crack}</svg>`;
  }
  const [cx, cy, deg, scale] = sp.cap ?? [2, sp.head + 6 - 48, -12, 0.78];
  const k: Ctx = { c, d, pen: p, mini, ink: inkOn(c), shellInk, u };
  // A piece: its outline in the theme's ink, and its broken edge, which
  // lies over the body, in ink that reads on the shell.
  const piece = (clip: "l" | "c", path: string, edge: string, q: Pen) =>
    `${filled(clip)}${q.line(path)}${q.line(edge, SW, shellInk)}`;
  // Inside the cap's group lines are drawn heavier, so they come out the
  // same weight once it's shrunk.
  const capPen = pen(p.k / scale);
  let cap = `<g transform="translate(${cx} ${cy}) rotate(${deg} 60 48) translate(60 48) scale(${scale}) translate(-60 -48)">${piece("c", CAP, CAP_EDGE, p)}${sp.through?.({ ...k, pen: capPen }) ?? ""}</g>`;
  if (sp.capBehind) {
    // Everything but those circles, widened by the body's outline.
    const holes = sp.capBehind.map(([x, y, r]) => {
      const R = r + SW * p.k;
      return `M${x - R} ${y}a${R} ${R} 0 1 0 ${2 * R} 0a${R} ${R} 0 1 0 ${-2 * R} 0Z`;
    });
    cap = `<clipPath id="cb${u}"><path clip-rule="evenodd" d="M-60 -60H180V200H-60Z${holes.join("")}"/></clipPath><g clip-path="url(#cb${u})">${cap}</g>`;
  }
  return `${open}${sp.back?.(k) ?? ""}${p.union(sp.body(), c)}${eyes(look.eyes, sp.eye, k.ink, p, mini ? 1.35 : 1)}${sp.mouth ? p.line(sp.mouth, 2.2, k.ink) : ""}${sp.face?.(k) ?? ""}${sp.under?.(k) ?? ""}${piece("l", low, lowEdge, p)}${sp.front?.(k) ?? ""}${cap}${sp.top?.(k) ?? ""}</svg>`;
}

function hashName(name: string): number {
  let h = 2166136261;
  for (const ch of (name || "taskling").toLowerCase()) {
    h ^= ch.charCodeAt(0);
    h = Math.imul(h, 16777619) >>> 0;
  }
  return h;
}

/** A look picked from the name, avoiding species+body pairs already `used`. */
export function defaultLook(name: string, used: Set<string> = new Set()): Look {
  const h = hashName(name);
  for (let i = 0; i < 60; i++) {
    const species = SPECIES[(h + i) % SPECIES.length]![0];
    const body = PALETTE[((h >>> 4) + i * 3) % 9]![1];
    if (used.has(species + body)) continue;
    let shell = PALETTE[((h >>> 9) + i) % 9]![1];
    if (shell === body) shell = PALETTE[0]![1] === body ? PALETTE[1]![1] : PALETTE[0]![1];
    // Pairs this close in brightness (green on teal, red on brown) blur
    // together; a look picked by hand may still have one.
    if (contrast(body, shell) < 1.5) continue;
    return {
      species,
      body,
      shell,
      pattern: PATTERNS[(h >>> 14) % PATTERNS.length]![0],
      eyes: EYES[(h >>> 18) % EYES.length]![0],
    };
  }
  return { species: "chick", body: PALETTE[1]![1], shell: PALETTE[0]![1], pattern: "plain", eyes: "dot" };
}
