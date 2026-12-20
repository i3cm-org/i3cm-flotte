// Pages of the fleet module.
// - "Fleets" (flotte/main, work): one tile per agent with its session's state, how long it has been
//   in it, mail waiting, a drone that does not answer. The detail starts and stops the session;
//   with a pane profile it shows the snapshot with its age, fetches a new one, shares the pane,
//   and lists the last inputs with their outcome. The page never types into a pane: the kernel
//   takes input only with a token of the caller's own, so whoever may type gets the command lines
//   to copy (`i3cm sendkeys`, `i3cm showpane`), with the account id and never a token. Sessions
//   shared with the user outside the fleets they can see come in a list of their own. The
//   overview is read again every 15 s.
// - "Manage fleets" (flotte/fleets, moduleadmin): create and retire fleets, bind the drone account,
//   add and remove agents, link agent accounts. Per agent it shows the state of its account (switched
//   off or not, token expiry with a warning 14 days ahead, when the code was redeemed, attempts with
//   a used code) and whether the agent registered its pane, and the lines to copy that make the
//   account and issue a code (`i3cm op`, with the caller's own token) and redeem it where the
//   fleet runs; the page itself holds no token and shows no raw HTTP call.
// Everything goes through the module's operations and the kernel's snapshot route; the server
// checks every call. Texts from the pane are shown as text, never as markup.
import { I3cmElement, ApiError, el, objectHref } from "@i3cm/ui";
import { FlotteScreen } from "./screen.ts";

export interface SessionView {
  id: string;
  state: string;
  stateSince: string | null;
  mailSince: string | null;
  startedBy: string | null;
  droneSilent: boolean;
  holders: { mode: string; account: string }[] | null;
}

export interface AgentView {
  id: string;
  name: string;
  slot: number;
  profile: string;
  state: string;
  account: string | null;
  /** whether the agent registered its pane itself; null when the caller cannot tell */
  registered?: boolean | null;
  /** the state of an account the module made, for its sponsor: never a code or a token */
  accountInfo?: {
    active?: boolean; tokens?: number; tokenExpires?: string | null;
    redeemedAt?: string | null; attemptsAfterUse?: number | null; lastUsed?: string | null;
  } | null;
  session?: SessionView;
  canStart?: boolean;
  canShare?: boolean;
  canWrite?: boolean;
  canScreen?: boolean;
}

export interface FleetView {
  id: string;
  name: string;
  state: string;
  maxAgents: number;
  profiles: string[];
  drone: string | null;
  sealKey: string;
  droneVersion: string;
  agents: AgentView[];
}

export interface Overview {
  fleets: FleetView[];
  /** sessions shared with the caller whose fleet it cannot see */
  shared?: AgentView[];
  canAdmin: boolean;
  now: string;
}

/** Characters the kernel takes in one input. */
export const MAX_KEYS = 1024;

/** The line that asks an agent to read its inbox. */
export const WAKE_LINE = "Check your a2a inbox.";

/** Ids as the kernel gives them (UUIDs, as the enrolment tool takes them); anything else gets no
 * command line. */
const ACCOUNT_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

/** The command lines to copy for an agent's pane; none for an id that is not one. */
export function commands(account: string): { input: string; wake: string; show: string } | null {
  if (!ACCOUNT_ID.test(account)) return null;
  return {
    input: `i3cm sendkeys ${account} --enter -`,
    wake: `i3cm sendkeys ${account} --enter -- "${WAKE_LINE}"`,
    show: `i3cm showpane ${account}`,
  };
}

/** Agent names as the module takes them; anything else gets no command line. */
const AGENT_NAME = /^[a-z0-9][a-z0-9-]{0,39}$/;

/** A line that runs an operation of the module with the caller's own token (`i3cm op`), for an
 * operation the kernel takes only with a token of the caller's own. */
function opLine(op: string, agent: string, extra = ""): string {
  return `i3cm op flotte ${op} --param agent=${agent}${extra}`;
}

/** The command lines for an agent's own account: make it, issue a code (its sponsor only; the
 * form with `force=true` while the agent runs), and redeem the code where the fleet runs, typed
 * without echo (`enroll`) or from a file (`enrollFile`), under the uid that owns the agent's
 * home. None for ids or names that are not ones. */
export function accountCommands(agent: string, name: string, account: string | null):
  { create?: string; code?: string; codeForce?: string; enroll?: string; enrollFile?: string } | null {
  if (!ACCOUNT_ID.test(agent) || !AGENT_NAME.test(name)) return null;
  if (!account) return { create: opLine("createAccount", agent) };
  if (!ACCOUNT_ID.test(account)) return null;
  const tool = `i3cm-flotte-enroll --agent ${name} --account ${account}`;
  return {
    code: opLine("issueCode", agent),
    codeForce: opLine("issueCode", agent, " --param force=true"),
    enroll: `docker exec -it -u <agent-uid> <container> ${tool}`,
    enrollFile: `docker exec -i -u <agent-uid> <container> ${tool} < <code-file>`,
  };
}

/** Days a token's end is announced ahead. */
export const TOKEN_WARN_DAYS = 14;

/** Whether a token ends within `TOKEN_WARN_DAYS` of `now` (or has ended). */
export function tokenEndsSoon(expires: string | null | undefined, now: string): boolean {
  if (!expires) return false;
  const left = Date.parse(expires) - Date.parse(now);
  return Number.isFinite(left) && left <= TOKEN_WARN_DAYS * 86_400_000;
}

/** Error ids of the pane route that the page explains in its own words. */
const PANE_ERRORS = [
  "pane.no_provider", "pane.ambiguous", "pane.token_required", "pane.keys_too_long", "rights.denied",
  "operation.pane_only", "module.upgrade_pending", "module.no_runtime", "flotte.own_pane",
  // not of the pane routes: `sharePane` and the other operations for people
  "operation.human_only",
];

/** Signal class of a session state. */
export function signal(state: string): string {
  if (state === "trust_prompt" || state === "auth_prompt") return "attention";
  if (state === "running") return "ok";
  if (state === "exited") return "warning";
  if (state === "starting") return "busy";
  return "idle";
}

/** Makes special characters of an input visible before it is sent. */
export function visible(keys: string): string {
  return [...keys]
    .map((c) => {
      const n = c.codePointAt(0) ?? 0;
      if (c === " ") return "·";
      if (c === "\t") return "⇥";
      if (n < 0x20 || n === 0x7f || (n >= 0x80 && n < 0xa0)) return `<${n.toString(16).padStart(2, "0")}>`;
      if (/[\u00ad\u061c\u180e\u200b-\u200f\u2028-\u202e\u2060-\u2069\ufeff\u{e0000}-\u{e007f}]/u.test(c)) {
        return `<U+${n.toString(16).toUpperCase()}>`;
      }
      return c;
    })
    .join("");
}

/** Duration since an ISO time, in words. */
export function since(iso: string | null, now: string): string {
  if (!iso) return "";
  const s = Math.max(0, Math.round((Date.parse(now) - Date.parse(iso)) / 1000));
  if (s < 90) return `${s} s`;
  if (s < 90 * 60) return `${Math.round(s / 60)} min`;
  if (s < 48 * 3600) return `${Math.round(s / 3600)} h`;
  return `${Math.round(s / 86400)} d`;
}

const READS = ["overview", "jobs"];
/** How often the overview is read again, and how a new snapshot is waited for. */
export const TICK_MS = 15_000;
export const FOLLOW_MS = 2_000;
export const FOLLOW_TIMES = 5;

/** A pause that does not keep a test run alive. */
export function pause(ms: number): Promise<void> {
  return new Promise((done) => {
    const h = setTimeout(done, ms);
    (h as unknown as { unref?: () => void }).unref?.();
  });
}

/** The answer of `GET /v1/agents/{account}/pane`: without a right to the snapshot, no `text`. */
interface PaneView {
  text?: string | null;
  ageSeconds: number | null;
  job?: string;
  reason?: string;
}

interface JobView {
  id: string;
  kind: string;
  state: string;
  error: string | null;
  payload: string | null;
  requestedAt: string;
}

/** A link to an object; text only for what is not an object id. */
export function link(id: string, text: string = id): HTMLElement | string {
  try {
    return el("a", { href: objectHref(id) }, text);
  } catch {
    return text;
  }
}

abstract class FlottePage extends I3cmElement {
  protected note: HTMLElement = el("div", { class: "flotte-note", role: "status" });
  protected data: Overview | null = null;
  private loaded = false;

  override update(): void {
    if (!this.loaded) {
      this.loaded = true;
      void this.reload();
      const h = setInterval(() => {
        if (!this.isConnected) clearInterval(h);
        else if (this.quiet()) void this.reload();
      }, TICK_MS);
      (h as unknown as { unref?: () => void }).unref?.();
    }
  }

  /** Whether the regular reading may render now. */
  protected quiet(): boolean {
    return true;
  }

  protected async op<T>(name: string, params: Record<string, unknown>): Promise<T> {
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (!READS.includes(name)) headers["Idempotency-Key"] = crypto.randomUUID();
    const r = await this.api(`/v1/modules/flotte/ops/${name}`, { method: "POST", headers, body: JSON.stringify(params) });
    return (await r.json()) as T;
  }

  /** Shows an error. With `wayOut` (the key of a text that says what to do), the kernel's own
   * message comes first, then that text: an operation that deletes an account (`removeAgent`,
   * `linkAccount`) explains why the kernel refused and how to get past it. */
  protected fail(e: unknown, wayOut?: string): void {
    let text = String(e);
    // the module's own refusals (`flotte.…`) and the kernel's checks of the call say what to do
    // themselves; the way out is for the kernel refusing to delete the account
    if (e instanceof ApiError && /^(flotte|operation|idempotency)\./.test(e.error_id ?? "")) wayOut = undefined;
    if (e instanceof ApiError) {
      text = !wayOut && e.error_id && PANE_ERRORS.includes(e.error_id)
        ? this.t(`flotte-ui-error-${e.error_id.replace(".", "-")}`)
        : [e.description, e.hint].filter((x) => !!x).join(" ");
    }
    const parts: (HTMLElement | string)[] = [el("strong", {}, this.t("flotte-ui-error")), ": ", text];
    if (wayOut) parts.push(" ", el("span", { class: "flotte-way-out" }, this.t(wayOut)));
    this.note.replaceChildren(...parts);
  }

  protected async act(name: string, params: Record<string, unknown>, wayOut?: string): Promise<void> {
    try {
      await this.op(name, params);
      this.note.replaceChildren();
      this.changed();
      await this.reload();
    } catch (e) {
      this.fail(e, wayOut);
    }
  }

  async reload(): Promise<void> {
    try {
      this.data = await this.op<Overview>("overview", {});
      this.render();
    } catch (e) {
      this.fail(e);
      this.replaceChildren(this.note);
    }
  }

  protected abstract render(): void;

  protected state(prefix: string, value: string): string {
    return this.t(`flotte-${prefix}-state-${value}`);
  }
}

// ---------------------------------------------------------------------------------------------
// Page "Fleets"

export class FlotteMain extends FlottePage {
  private open: string | null = null;
  /** per agent: the snapshot and the last inputs, kept across renders */
  private screens = new Map<string, FlotteScreen>();
  private jobLists = new Map<string, HTMLElement>();

  protected render(): void {
    const d = this.data;
    if (!d) return;
    const body = el("div", { class: "flotte-body" });
    const shared = d.shared ?? [];
    if (d.fleets.length === 0 && shared.length === 0) body.append(el("p", {}, this.t("flotte-ui-no-fleets")));
    for (const f of d.fleets) {
      const tiles = el("div", { class: "flotte-tiles", role: "list" });
      for (const a of f.agents) tiles.append(this.tile(f, a, d.now));
      if (f.agents.length === 0) tiles.append(el("p", {}, this.t("flotte-ui-no-agents")));
      body.append(
        el("section", { class: "flotte-fleet", "data-fleet": f.id },
          el("h3", {}, link(f.id, f.name), " · ", this.state("Fleet", f.state)),
          tiles),
      );
    }
    if (shared.length > 0) {
      const tiles = el("div", { class: "flotte-tiles", role: "list" });
      for (const a of shared) tiles.append(this.tile(null, a, d.now));
      body.append(el("section", { class: "flotte-fleet", "data-shared": "" }, el("h3", {}, this.t("flotte-ui-shared")), tiles));
    }
    const agent = this.agent();
    this.replaceChildren(this.note, body, ...(agent ? [this.detail(agent[0], agent[1])] : []));
  }

  private agent(): [FleetView | null, AgentView] | null {
    for (const f of this.data?.fleets ?? []) for (const a of f.agents) if (a.id === this.open) return [f, a];
    for (const a of this.data?.shared ?? []) if (a.id === this.open) return [null, a];
    return null;
  }

  private tile(f: FleetView | null, a: AgentView, now: string): HTMLElement {
    const s = a.session;
    const st = s?.state ?? "stopped";
    const lines: (HTMLElement | string)[] = [
      el("strong", {}, a.name),
      el("span", { class: `flotte-state flotte-signal-${signal(st)}` }, this.state("Session", st)),
      el("span", { class: "flotte-since" }, `${this.t("flotte-ui-since")} ${since(s?.stateSince ?? null, now)}`),
    ];
    if (s?.mailSince) lines.push(el("span", { class: "flotte-mail" }, `${this.t("flotte-ui-mail-since")} ${since(s.mailSince, now)}`));
    if (f && (s?.droneSilent || f.state !== "running")) lines.push(el("span", { class: "flotte-silent" }, this.t("flotte-ui-drone"), ": ", this.state("Fleet", f.state)));
    if (a.state === "removing") lines.push(el("span", {}, this.state("Agent", a.state)));
    if (a.registered === false) lines.push(el("span", { class: "flotte-not-registered-mark" }, this.t("flotte-ui-not-registered-short")));
    return el("button", {
      type: "button", role: "listitem", class: `flotte-tile flotte-signal-${signal(st)}`, "data-agent": a.id,
      "aria-pressed": a.id === this.open ? "true" : "false",
      onclick: () => {
        this.open = a.id === this.open ? null : a.id;
        this.render();
        if (this.open) this.opened(a);
      },
    }, ...lines);
  }

  /** What an opened detail reads once: the snapshot and the last inputs. */
  private opened(a: AgentView): void {
    if (a.canScreen && a.account) void this.show(a);
    if (a.canScreen && a.session) void this.jobs(a);
  }

  private screenOf(a: AgentView): FlotteScreen {
    let screen = this.screens.get(a.id);
    if (!screen) {
      screen = document.createElement("flotte-screen") as FlotteScreen;
      this.screens.set(a.id, screen);
    }
    Object.assign(screen, { api: this.api, t: this.t, lang: this.lang, theme: this.theme });
    return screen;
  }

  private jobsOf(a: AgentView): HTMLElement {
    let box = this.jobLists.get(a.id);
    if (!box) {
      box = el("div", { class: "flotte-jobs" });
      this.jobLists.set(a.id, box);
    }
    return box;
  }

  private detail(f: FleetView | null, a: AgentView): HTMLElement {
    const s = a.session;
    const box = el("section", { class: "flotte-detail", "data-detail": a.id },
      el("h3", {}, link(a.id, a.name), f ? ` · ${f.name} · ${this.t("flotte-ui-slot")} ${a.slot} · ${a.profile}` : ""));
    if (!s) return box;
    const st = s.state;
    if (a.canStart) {
      const startable = st === "stopped" || st === "exited";
      box.append(el("div", { class: "flotte-actions" },
        startable
          ? el("button", { type: "button", "data-do": "start", onclick: () => void this.act("startSession", { agent: a.id }) }, this.t("flotte-ui-start"))
          : el("button", { type: "button", "data-do": "stop", onclick: () => void this.act("stopSession", { agent: a.id }) }, this.t("flotte-ui-stop"))));
    }
    if (!a.canScreen) {
      box.append(el("p", { class: "flotte-no-screen" }, this.t("flotte-ui-screen-none")));
      return box;
    }
    if (!a.account) {
      // the pane routes go through the agent's account; without one there is nothing to show
      box.append(el("p", { class: "flotte-no-account" }, this.t("flotte-ui-no-account")));
    } else {
      if (a.registered === false) {
        box.append(el("p", { class: "flotte-not-registered" }, this.t("flotte-ui-not-registered")));
      }
      box.append(el("div", { class: "flotte-actions" },
        el("button", { type: "button", "data-do": "show", onclick: () => { void this.show(a); void this.jobs(a); } }, this.t("flotte-ui-refresh"))),
        this.screenOf(a));
      if (a.canWrite) box.append(this.commandLines(a.account));
    }
    if (a.canShare) box.append(this.share(a));
    box.append(this.jobsOf(a));
    return box;
  }

  /** The snapshot through the kernel's pane route; a newer one on its way is waited for. */
  async show(a: AgentView): Promise<void> {
    if (!a.account) return;
    const screen = this.screenOf(a);
    try {
      for (let n = 0; ; n++) {
        const r = await this.api(`/v1/agents/${encodeURIComponent(a.account)}/pane`);
        const v = (await r.json()) as PaneView;
        screen.show(v.text ?? null, v.ageSeconds, !!v.job);
        if (!v.job || n >= FOLLOW_TIMES) return;
        await pause(FOLLOW_MS);
      }
    } catch (e) {
      this.fail(e);
    }
  }

  /** The command lines to copy for whoever may type: the account id, never a token. */
  private commandLines(account: string): HTMLElement {
    const c = commands(account);
    const box = el("div", { class: "flotte-commands" }, el("h4", {}, this.t("flotte-ui-commands")));
    if (!c) {
      box.append(el("p", { class: "flotte-no-command" }, this.t("flotte-ui-command-bad-id")));
      return box;
    }
    const line = (name: string, label: string, text: string) =>
      el("div", { class: "flotte-command", "data-command": name },
        el("span", {}, label), " ", el("code", {}, text), " ",
        el("button", {
          type: "button", "data-copy": name,
          onclick: () => void (globalThis.navigator?.clipboard?.writeText(text) ?? Promise.resolve()).catch(() => undefined),
        }, this.t("flotte-ui-copy")));
    box.append(
      el("p", { class: "flotte-commands-why" }, this.t("flotte-ui-commands-why")),
      line("input", this.t("flotte-ui-command-input"), c.input),
      line("wake", this.t("flotte-ui-command-wake"), c.wake),
      line("show", this.t("flotte-ui-command-show"), c.show),
      el("p", { class: "flotte-warning" }, this.t("flotte-ui-input-warning")),
      el("p", { class: "flotte-limit" }, this.t("flotte-ui-input-limit")));
    return box;
  }

  private share(a: AgentView): HTMLElement {
    const to = el("input", { type: "text", "aria-label": this.t("flotte-ui-share-account") }) as HTMLInputElement;
    const mode = el("select", { "aria-label": this.t("flotte-ui-share-mode") },
      el("option", { value: "read" }, this.t("flotte-ui-mode-read")),
      el("option", { value: "write" }, this.t("flotte-ui-mode-write"))) as HTMLSelectElement;
    const list = el("ul", {});
    for (const h of a.session?.holders ?? []) {
      list.append(el("li", {}, link(h.account, h.account), ` (${h.mode}) `,
        el("button", { type: "button", onclick: () => void this.act("unsharePane", { agent: a.id, to: h.account }) }, this.t("flotte-ui-unshare"))));
    }
    return el("div", { class: "flotte-share" }, el("h4", {}, this.t("flotte-ui-share")), list,
      el("label", {}, this.t("flotte-ui-share-account"), " ", to), mode,
      el("button", { type: "button", "data-do": "share", onclick: () => void this.act("sharePane", { agent: a.id, to: to.value.trim(), mode: mode.value }) }, this.t("flotte-ui-share")));
  }

  /** Reads the session's last jobs and lists its inputs; the jobs, or null without the right. */
  private async jobs(a: AgentView): Promise<JobView[] | null> {
    const box = this.jobsOf(a);
    try {
      const v = await this.op<{ jobs: JobView[] }>("jobs", { session: a.session?.id, limit: 10 });
      const keys = v.jobs.filter((j) => j.kind === "keys");
      if (keys.length === 0) {
        box.replaceChildren();
        return v.jobs;
      }
      const list = el("ul", {});
      for (const j of keys) {
        list.append(el("li", { "data-job": j.id }, el("code", {}, visible(j.payload ?? "")), " → ",
          this.t(`flotte-Job-state-${j.state}`), j.error ? ` (${this.t(`flotte-Job-error-${j.error}`)})` : ""));
      }
      box.replaceChildren(el("h4", {}, this.t("flotte-ui-last-inputs")), list);
      return v.jobs;
    } catch {
      // without the right to read jobs the list stays empty
      return null;
    }
  }
}

// ---------------------------------------------------------------------------------------------
// Page "Manage fleets"

export class FlotteFleets extends FlottePage {
  protected render(): void {
    const d = this.data;
    if (!d) return;
    const name = el("input", { type: "text", "aria-label": this.t("flotte-ui-fleet-name") }) as HTMLInputElement;
    const max = el("input", { type: "number", min: "1", max: "20", value: "10", "aria-label": this.t("flotte-ui-max-agents") }) as HTMLInputElement;
    const create = el("section", { class: "flotte-create" }, el("h3", {}, this.t("flotte-ui-create-fleet")),
      el("label", {}, this.t("flotte-ui-fleet-name"), " ", name), el("label", {}, this.t("flotte-ui-max-agents"), " ", max),
      el("button", { type: "button", "data-do": "create", onclick: () => void this.act("createFleet", { name: name.value.trim(), maxAgents: Number(max.value) }) }, this.t("flotte-ui-create-fleet")));
    const list = el("div", {});
    for (const f of d.fleets) list.append(this.fleet(f, d));
    if (d.fleets.length === 0) list.append(el("p", {}, this.t("flotte-ui-no-fleets")));
    this.replaceChildren(this.note, create, list);
  }

  private fleet(f: FleetView, d: Overview): HTMLElement {
    const drone = el("input", { type: "text", "aria-label": this.t("flotte-ui-drone-account") }) as HTMLInputElement;
    const agentName = el("input", { type: "text", "aria-label": this.t("flotte-ui-agent-name") }) as HTMLInputElement;
    const profile = el("select", { "aria-label": this.t("flotte-ui-profile") }) as HTMLSelectElement;
    for (const p of f.profiles) profile.append(el("option", { value: p }, p));
    const retired = f.state === "retired";
    const box = el("section", { class: "flotte-fleet", "data-fleet": f.id },
      el("h3", {}, link(f.id, f.name), " · ", this.state("Fleet", f.state)),
      el("p", {}, `${this.t("flotte-ui-slots")}: ${f.maxAgents} · ${this.t("flotte-ui-drone")}: `,
        f.drone ? link(f.drone, f.drone) : "–",
        f.droneVersion ? ` · ${this.t("flotte-ui-drone-version")} ${f.droneVersion}` : "",
        f.sealKey ? ` · ${this.t("flotte-ui-seal-key")} ${f.sealKey.slice(0, 16)}…` : ""));
    if (retired) return box;
    box.append(
      el("div", { class: "flotte-actions" },
        el("label", {}, this.t("flotte-ui-drone-account"), " ", drone),
        el("button", { type: "button", "data-do": "bind", onclick: () => void this.act("bindDrone", { fleet: f.id, drone: drone.value.trim() }) }, this.t("flotte-ui-bind-drone")),
        el("button", { type: "button", "data-do": "retire", onclick: () => { if (confirm(this.t("flotte-ui-retire-confirm"))) void this.act("retireFleet", { fleet: f.id }); } }, this.t("flotte-ui-retire"))),
      el("div", { class: "flotte-actions" },
        el("label", {}, this.t("flotte-ui-agent-name"), " ", agentName), profile,
        el("button", { type: "button", "data-do": "add", onclick: () => void this.act("addAgent", { fleet: f.id, name: agentName.value.trim(), profile: profile.value }) }, this.t("flotte-ui-add-agent"))));
    const agents = el("ul", {});
    for (const a of f.agents) {
      const acct = el("input", { type: "text", "aria-label": this.t("flotte-ui-agent-account") }) as HTMLInputElement;
      agents.append(el("li", { "data-agent": a.id }, link(a.id, a.name), ` · ${this.t("flotte-ui-slot")} ${a.slot} · ${a.profile} · ${this.state("Agent", a.state)} `,
        a.account ? link(a.account, a.account) : el("span", {}, acct,
          el("button", { type: "button", "data-do": "link", onclick: () => void this.act("linkAccount", { agent: a.id, account: acct.value.trim() }, "flotte-ui-delete-account-failed") }, this.t("flotte-ui-link-account"))),
        a.state === "active" ? el("button", { type: "button", "data-do": "remove", onclick: () => { if (confirm(this.removeQuestion(a))) void this.act("removeAgent", { agent: a.id }, "flotte-ui-delete-account-failed"); } }, this.t("flotte-ui-remove")) : "",
        a.state === "active" ? this.accountState(a, d.now) : "",
        a.state === "active" ? this.accountLines(a) : ""));
    }
    box.append(agents);
    return box;
  }

  /** The question before an agent is removed. The kernel tells the state of an account (in
   * `accountInfo`) only for one the module made, and so is deleted with the agent, which cannot
   * be undone; any other account is only unbound. When the page cannot tell, it says both. */
  private removeQuestion(a: AgentView): string {
    const parts = [this.t("flotte-ui-remove-confirm")];
    if (a.account) {
      if (a.accountInfo) parts.push(this.t("flotte-ui-remove-confirm-deleted"));
      else parts.push(this.t("flotte-ui-remove-confirm-deleted"), this.t("flotte-ui-remove-confirm-unbound"));
    }
    return parts.join(" ");
  }

  /** The state of the agent's account and registration: switched off, the token's end (with a
   * warning 14 days ahead), when the code was redeemed, attempts with a used code (a sign that the
   * code reached someone else), and whether the agent registered its pane. Never a code or a
   * token. */
  private accountState(a: AgentView, now: string): HTMLElement {
    const box = el("ul", { class: "flotte-account-state", "data-account-state": a.id });
    const item = (name: string, warn: boolean, ...content: (HTMLElement | string)[]) =>
      box.append(el("li", { class: warn ? `flotte-${name} flotte-warning` : `flotte-${name}`, "data-state": name }, ...content));
    const info = a.accountInfo;
    if (info) {
      if (info.active === false) item("account-disabled", true, this.t("flotte-ui-account-disabled"));
      if (info.tokenExpires) {
        item("token-expires", false, `${this.t("flotte-ui-token-expires")} ${info.tokenExpires}`);
        if (tokenEndsSoon(info.tokenExpires, now)) item("token-warning", true, this.t("flotte-ui-token-ends-soon"));
      } else if (a.account) {
        item("token-none", false, this.t("flotte-ui-token-none"));
      }
      item("redeemed-at", false, `${this.t("flotte-ui-redeemed-at")} ${info.redeemedAt ?? "–"}`);
      const tries = info.attemptsAfterUse ?? 0;
      item("attempts", tries > 0, `${this.t("flotte-ui-attempts-after-use")} ${tries}`);
    }
    if (a.account) {
      if (a.registered === true) item("registered", false, this.t("flotte-ui-registered"));
      else if (a.registered === false) item("not-registered", true, this.t("flotte-ui-not-registered"));
    }
    return box;
  }

  /** Lines to copy for the agent's own account: the page holds no token of its own, and the
   * kernel makes accounts and codes only for a person with one. */
  private accountLines(a: AgentView): HTMLElement {
    const box = el("div", { class: "flotte-commands", "data-account-lines": a.id });
    const c = accountCommands(a.id, a.name, a.account);
    if (!c) {
      box.append(el("p", { class: "flotte-no-command" }, this.t("flotte-ui-command-bad-id")));
      return box;
    }
    const line = (name: string, label: string, text: string) =>
      el("div", { class: "flotte-command", "data-command": name },
        el("span", {}, label), " ", el("code", {}, text), " ",
        el("button", {
          type: "button", "data-copy": name,
          onclick: () => void (globalThis.navigator?.clipboard?.writeText(text) ?? Promise.resolve()).catch(() => undefined),
        }, this.t("flotte-ui-copy")));
    if (c.create) box.append(line("create", this.t("flotte-ui-command-create-account"), c.create));
    if (c.code) {
      box.append(line("code", this.t("flotte-ui-command-issue-code"), c.code),
        el("p", { class: "flotte-code-ends-token" }, this.t("flotte-ui-command-code-ends-token")),
        el("p", { class: "flotte-code-note" }, this.t("flotte-ui-command-code-note")));
    }
    if (c.codeForce) box.append(line("code-force", this.t("flotte-ui-command-issue-code-force"), c.codeForce));
    if (c.enroll) box.append(line("enroll", this.t("flotte-ui-command-enroll"), c.enroll));
    if (c.enrollFile) box.append(line("enroll-file", this.t("flotte-ui-command-enroll-file"), c.enrollFile));
    if (c.enroll) box.append(el("p", { class: "flotte-enroll-exits" }, this.t("flotte-ui-command-enroll-exits")));
    return box;
  }
}

if (!customElements.get("flotte-main")) customElements.define("flotte-main", FlotteMain);
if (!customElements.get("flotte-fleets")) customElements.define("flotte-fleets", FlotteFleets);
