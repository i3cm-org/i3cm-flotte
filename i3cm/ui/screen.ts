// <flotte-screen>: shows one snapshot of a pane. The text goes into the page only as text (never as
// markup); colours and emphasis of SGR sequences become classes. The component sends no keys; it
// always shows the age of the snapshot.
import { I3cmElement, el } from "@i3cm/ui";

/** A run of text with its classes. */
export interface Run {
  text: string;
  classes: string[];
}

interface Pen {
  bold: boolean;
  underline: boolean;
  inverse: boolean;
  fg: number | null;
  bg: number | null;
}

const plain = (): Pen => ({ bold: false, underline: false, inverse: false, fg: null, bg: null });

function classesOf(p: Pen): string[] {
  const c: string[] = [];
  if (p.bold) c.push("flotte-b");
  if (p.underline) c.push("flotte-u");
  if (p.inverse) c.push("flotte-inv");
  if (p.fg !== null) c.push(`flotte-fg${p.fg}`);
  if (p.bg !== null) c.push(`flotte-bg${p.bg}`);
  return c;
}

/** Applies the parameters of one SGR sequence. A parameter may carry sub-parameters after `:`
 *  (`38:5:n`, `38:2::r:g:b`, `4:3`); they belong to it and never count as parameters of their own. */
function apply(p: Pen, groups: number[][]): void {
  if (groups.length === 0) groups = [[0]];
  for (let g = 0; g < groups.length; g++) {
    const [n, ...sub] = groups[g];
    if ((n === 38 || n === 48) && sub.length > 0) {
      // colour with sub-parameters: 5 is a palette index, the rest is dropped
      const c = sub[0] === 5 ? sub[1] : undefined;
      if (c !== undefined && c < 16) {
        if (n === 38) p.fg = c;
        else p.bg = c;
      }
      continue;
    }
    if (n === 4 && sub.length > 0) {
      p.underline = sub[0] !== 0;
      continue;
    }
    const params = groups.map((x) => x[0]);
    const i = g;
    if (n === 0) Object.assign(p, plain());
    else if (n === 1) p.bold = true;
    else if (n === 4) p.underline = true;
    else if (n === 7) p.inverse = true;
    else if (n === 22) p.bold = false;
    else if (n === 24) p.underline = false;
    else if (n === 27) p.inverse = false;
    else if (n >= 30 && n <= 37) p.fg = n - 30;
    else if (n === 39) p.fg = null;
    else if (n >= 40 && n <= 47) p.bg = n - 40;
    else if (n === 49) p.bg = null;
    else if (n >= 90 && n <= 97) p.fg = n - 90 + 8;
    else if (n >= 100 && n <= 107) p.bg = n - 100 + 8;
    else if ((n === 38 || n === 48) && params[i + 1] === 5) {
      // 256 colours: the first 16 are kept, the rest is dropped
      const c = params[i + 2];
      if (c !== undefined && c < 16) {
        if (n === 38) p.fg = c;
        else p.bg = c;
      }
      g += 2;
    } else if ((n === 38 || n === 48) && params[i + 1] === 2) {
      g += 4; // true colour is dropped
    }
  }
}

/** Splits a snapshot (only SGR sequences besides text, as the module stores it) into runs. Any
 *  other escape sequence is dropped; the text is never interpreted. */
export function runs(screen: string): Run[] {
  const out: Run[] = [];
  const pen = plain();
  let text = "";
  const flush = () => {
    if (text) out.push({ text, classes: classesOf(pen) });
    text = "";
  };
  let i = 0;
  while (i < screen.length) {
    const ch = screen[i];
    if (ch === "\u001b") {
      const m = /^\u001b\[([0-9;:]*)m/.exec(screen.slice(i, i + 200));
      flush();
      if (m) {
        const num = (x: string) => (x === "" ? 0 : Number(x));
        apply(pen, m[1] === "" ? [] : m[1].split(";").map((x) => x.split(":").map(num)));
        i += m[0].length;
      } else {
        i += 1;
      }
      continue;
    }
    text += ch;
    i += 1;
  }
  flush();
  return out;
}

/** Colours of the scheme for the classes (inline styles are allowed by the frame's policy). */
const PALETTE = [
  "#1e1e1e", "#c0392b", "#27ae60", "#b7950b", "#2e6fbf", "#8e44ad", "#16a085", "#bdc3c7",
  "#7f8c8d", "#e74c3c", "#2ecc71", "#f1c40f", "#5dade2", "#bb8fce", "#48c9b0", "#ffffff",
];

export function stylesheet(): string {
  const rules = [
    ".flotte-screen-text{font-family:ui-monospace,monospace;white-space:pre;overflow:auto;padding:.5em;" +
      "background:var(--neutral-layer-2,#111);color:var(--neutral-foreground-rest,#ddd);max-height:40em}",
    ".flotte-b{font-weight:bold}",
    ".flotte-u{text-decoration:underline}",
    ".flotte-inv{filter:invert(1)}",
    ".flotte-screen-age{font-size:.85em;opacity:.8}",
  ];
  PALETTE.forEach((c, n) => {
    rules.push(`.flotte-fg${n}{color:${c}}`, `.flotte-bg${n}{background:${c}}`);
  });
  return rules.join("\n");
}

/** Age in words: seconds, minutes, hours. */
export function age(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || seconds < 0) return "";
  if (seconds < 90) return `${seconds} s`;
  if (seconds < 90 * 60) return `${Math.round(seconds / 60)} min`;
  return `${Math.round(seconds / 3600)} h`;
}

export class FlotteScreen extends I3cmElement {
  /** The snapshot, its age in seconds, and whether a newer one is on its way. */
  screen: string | null = null;
  ageSeconds: number | null = null;
  waiting = false;
  /** When `ageSeconds` was told; the age goes on from there. */
  private toldAt = 0;
  private head: HTMLElement | null = null;

  show(screen: string | null, ageSeconds: number | null, waiting = false): void {
    this.screen = screen;
    this.ageSeconds = ageSeconds;
    this.toldAt = Date.now();
    this.waiting = waiting;
    this.update();
  }

  /** The line above the snapshot with its age by now; the snapshot itself is neither read nor drawn anew. */
  aged(): void {
    if (!this.head) return;
    const passed = Math.max(0, Math.floor((Date.now() - this.toldAt) / 1000));
    this.head.replaceChildren(`${this.t("flotte-ui-screen-at")}: ${age(this.ageSeconds === null ? null : this.ageSeconds + passed)}`,
      this.waiting ? ` · ${this.t("flotte-ui-screen-waiting")}` : "");
  }

  override update(): void {
    const head = el("div", { class: "flotte-screen-age" });
    this.head = null;
    if (this.screen === null || this.screen === "") {
      head.append(this.t(this.waiting ? "flotte-ui-screen-waiting" : "flotte-ui-screen-none"));
      this.replaceChildren(head);
      return;
    }
    this.head = head;
    this.aged();
    const pre = el("pre", { class: "flotte-screen-text" });
    for (const r of runs(this.screen)) {
      pre.append(r.classes.length ? el("span", { class: r.classes.join(" ") }, r.text) : r.text);
    }
    this.replaceChildren(el("style", {}, stylesheet()), head, pre);
  }
}

if (!customElements.get("flotte-screen")) customElements.define("flotte-screen", FlotteScreen);
