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

function apply(p: Pen, params: number[]): void {
  if (params.length === 0) params = [0];
  for (let i = 0; i < params.length; i++) {
    const n = params[i];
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
      i += 2;
    } else if ((n === 38 || n === 48) && params[i + 1] === 2) {
      i += 4; // true colour is dropped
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
      const m = /^\u001b\[([0-9;]*)m/.exec(screen.slice(i, i + 200));
      flush();
      if (m) {
        apply(pen, m[1] === "" ? [] : m[1].split(";").map((x) => (x === "" ? 0 : Number(x))));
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

  show(screen: string | null, ageSeconds: number | null, waiting = false): void {
    this.screen = screen;
    this.ageSeconds = ageSeconds;
    this.waiting = waiting;
    this.update();
  }

  override update(): void {
    const head = el("div", { class: "flotte-screen-age" });
    if (this.screen === null || this.screen === "") {
      head.append(this.t(this.waiting ? "flotte-ui-screen-waiting" : "flotte-ui-screen-none"));
      this.replaceChildren(head);
      return;
    }
    head.append(`${this.t("flotte-ui-screen-at")}: ${age(this.ageSeconds)}`);
    if (this.waiting) head.append(` · ${this.t("flotte-ui-screen-waiting")}`);
    const pre = el("pre", { class: "flotte-screen-text", role: "img", "aria-label": this.t("flotte-ui-screen-at") });
    for (const r of runs(this.screen)) {
      pre.append(r.classes.length ? el("span", { class: r.classes.join(" ") }, r.text) : r.text);
    }
    this.replaceChildren(el("style", {}, stylesheet()), head, pre);
  }
}

if (!customElements.get("flotte-screen")) customElements.define("flotte-screen", FlotteScreen);
