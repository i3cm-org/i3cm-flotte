// Pages of the fleet module.
// - "Fleets" (flotte/main, work): one tile per agent with its session's state, how long it has been
//   in it, mail waiting, a drone that does not answer. The detail starts and stops the session;
//   with a pane profile it shows the snapshot with its age, fetches a new one, takes an input
//   (shown first with visible special characters, sent only on "Send"), shares the pane, and lists
//   the last inputs with their outcome.
// - "Manage fleets" (flotte/fleets, moduleadmin): create and retire fleets, bind the drone account,
//   add and remove agents, link agent accounts.
// Everything goes through the module's operations and the kernel's pane routes; the server checks
// every call. Texts from the pane are shown as text, never as markup.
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
  canAdmin: boolean;
  now: string;
}

export const MAX_KEYS = 1024;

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
      if (/[​-‏‪-‮⁦-⁩﻿]/u.test(c)) return `<U+${n.toString(16).toUpperCase()}>`;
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
    }
  }

  protected async op<T>(name: string, params: Record<string, unknown>): Promise<T> {
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (!READS.includes(name)) headers["Idempotency-Key"] = crypto.randomUUID();
    const r = await this.api(`/v1/modules/flotte/ops/${name}`, { method: "POST", headers, body: JSON.stringify(params) });
    return (await r.json()) as T;
  }

  protected fail(e: unknown): void {
    let text = String(e);
    if (e instanceof ApiError) text = [e.description, e.hint].filter((x) => !!x).join(" ");
    this.note.replaceChildren(el("strong", {}, this.t("flotte-ui-error")), ": ", text);
  }

  protected async act(name: string, params: Record<string, unknown>): Promise<void> {
    try {
      await this.op(name, params);
      this.note.replaceChildren();
      this.changed();
      await this.reload();
    } catch (e) {
      this.fail(e);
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
  private draft = "";
  private enter = true;
  private confirming = false;

  protected render(): void {
    const d = this.data;
    if (!d) return;
    const body = el("div", { class: "flotte-body" });
    if (d.fleets.length === 0) body.append(el("p", {}, this.t("flotte-ui-no-fleets")));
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
    const agent = this.agent();
    this.replaceChildren(this.note, body, ...(agent ? [this.detail(agent[0], agent[1])] : []));
  }

  private agent(): [FleetView, AgentView] | null {
    for (const f of this.data?.fleets ?? []) for (const a of f.agents) if (a.id === this.open) return [f, a];
    return null;
  }

  private tile(f: FleetView, a: AgentView, now: string): HTMLElement {
    const s = a.session;
    const st = s?.state ?? "stopped";
    const lines: (HTMLElement | string)[] = [
      el("strong", {}, a.name),
      el("span", { class: `flotte-state flotte-signal-${signal(st)}` }, this.state("Session", st)),
      el("span", { class: "flotte-since" }, `${this.t("flotte-ui-since")} ${since(s?.stateSince ?? null, now)}`),
    ];
    if (s?.mailSince) lines.push(el("span", { class: "flotte-mail" }, `${this.t("flotte-ui-mail-since")} ${since(s.mailSince, now)}`));
    if (s?.droneSilent || f.state !== "running") lines.push(el("span", { class: "flotte-silent" }, this.t("flotte-ui-drone"), ": ", this.state("Fleet", f.state)));
    if (a.state === "removing") lines.push(el("span", {}, this.state("Agent", a.state)));
    return el("button", {
      type: "button", role: "listitem", class: `flotte-tile flotte-signal-${signal(st)}`, "data-agent": a.id,
      "aria-pressed": a.id === this.open ? "true" : "false",
      onclick: () => {
        this.open = a.id === this.open ? null : a.id;
        this.draft = "";
        this.confirming = false;
        this.render();
      },
    }, ...lines);
  }

  private detail(f: FleetView, a: AgentView): HTMLElement {
    const s = a.session;
    const box = el("section", { class: "flotte-detail", "data-detail": a.id },
      el("h3", {}, link(a.id, a.name), ` · ${f.name} · ${this.t("flotte-ui-slot")} ${a.slot} · ${a.profile}`));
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
    const screen = document.createElement("flotte-screen") as FlotteScreen;
    Object.assign(screen, { api: this.api, t: this.t, lang: this.lang, theme: this.theme });
    box.append(el("div", { class: "flotte-actions" },
      el("button", { type: "button", "data-do": "show", onclick: () => void this.show(a, screen) }, this.t("flotte-ui-refresh"))),
      screen);
    void this.show(a, screen);
    if (a.canWrite) box.append(this.input(a, screen));
    if (a.canShare) box.append(this.share(a));
    const jobs = el("div", { class: "flotte-jobs" });
    box.append(jobs);
    void this.jobs(s.id, jobs);
    return box;
  }

  /** The snapshot, through the kernel's pane route when the agent has an account. */
  async show(a: AgentView, screen: FlotteScreen): Promise<void> {
    try {
      let v: { screen: string | null; ageSeconds: number | null; job?: string };
      if (a.account) {
        const r = await this.api(`/v1/agents/${encodeURIComponent(a.account)}/pane`);
        v = (await r.json()) as typeof v;
      } else {
        v = await this.op("showPane", { session: a.session?.id });
      }
      screen.show(v.screen, v.ageSeconds, !!v.job);
    } catch (e) {
      this.fail(e);
    }
  }

  private input(a: AgentView, screen: FlotteScreen): HTMLElement {
    const field = el("textarea", { maxlength: String(MAX_KEYS), rows: "2", "aria-label": this.t("flotte-ui-input") }) as HTMLTextAreaElement;
    field.value = this.draft;
    const count = el("span", { class: "flotte-count" }, `${[...this.draft].length}/${MAX_KEYS}`);
    field.addEventListener("input", () => {
      this.draft = field.value;
      count.textContent = `${[...this.draft].length}/${MAX_KEYS}`;
    });
    const enter = el("input", { type: "checkbox" }) as HTMLInputElement;
    enter.checked = this.enter;
    enter.addEventListener("change", () => (this.enter = enter.checked));
    const form = el("div", { class: "flotte-input" },
      el("p", { class: "flotte-warning" }, this.t("flotte-ui-input-warning")),
      field, count, el("label", {}, enter, " ", this.t("flotte-ui-enter")));
    if (!this.confirming) {
      form.append(el("button", {
        type: "button", "data-do": "preview",
        onclick: () => {
          if (!this.draft) return;
          this.confirming = true;
          void this.show(a, screen);
          this.render();
        },
      }, this.t("flotte-ui-send")));
    } else {
      form.append(
        el("p", { class: "flotte-preview" }, this.t("flotte-ui-input-preview"), " ", el("code", {}, visible(this.draft)), this.enter ? " ⏎" : ""),
        el("button", { type: "button", "data-do": "send", onclick: () => void this.send(a) }, this.t("flotte-ui-send")),
        el("button", { type: "button", onclick: () => { this.confirming = false; this.render(); } }, this.t("flotte-ui-cancel")),
      );
    }
    return form;
  }

  async send(a: AgentView): Promise<void> {
    const body = JSON.stringify({ keys: this.draft, enter: this.enter });
    try {
      if (a.account) {
        await this.api(`/v1/agents/${encodeURIComponent(a.account)}/pane/keys`, {
          method: "POST", headers: { "Content-Type": "application/json", "Idempotency-Key": crypto.randomUUID() }, body,
        });
      } else {
        await this.op("sendKeys", { session: a.session?.id, keys: this.draft, enter: this.enter });
      }
      this.draft = "";
      this.confirming = false;
      this.note.replaceChildren();
      await this.reload();
    } catch (e) {
      this.fail(e);
    }
  }

  private share(a: AgentView): HTMLElement {
    const to = el("input", { type: "text", "aria-label": this.t("flotte-ui-share-account") }) as HTMLInputElement;
    const mode = el("select", { "aria-label": this.t("flotte-ui-share-mode") },
      el("option", { value: "view" }, this.t("flotte-ui-mode-view")),
      el("option", { value: "write" }, this.t("flotte-ui-mode-write"))) as HTMLSelectElement;
    const list = el("ul", {});
    for (const h of a.session?.holders ?? []) {
      list.append(el("li", {}, link(h.account, h.account), ` (${h.mode}) `,
        el("button", { type: "button", onclick: () => void this.act("unsharePane", { agent: a.id, to: h.account }) }, this.t("flotte-ui-unshare"))));
    }
    return el("div", { class: "flotte-share" }, el("h4", {}, this.t("flotte-ui-share")), list,
      el("label", {}, this.t("flotte-ui-share-account"), " ", to), mode,
      el("button", { type: "button", onclick: () => void this.act("sharePane", { agent: a.id, to: to.value.trim(), mode: mode.value }) }, this.t("flotte-ui-share")));
  }

  private async jobs(session: string, box: HTMLElement): Promise<void> {
    try {
      const v = await this.op<{ jobs: { id: string; kind: string; state: string; error: string | null; payload: string | null; requestedAt: string }[] }>("jobs", { session, limit: 10 });
      const keys = v.jobs.filter((j) => j.kind === "keys");
      if (keys.length === 0) return;
      const list = el("ul", {});
      for (const j of keys) {
        list.append(el("li", {}, el("code", {}, visible(j.payload ?? "")), " → ",
          this.t(`flotte-Job-state-${j.state}`), j.error ? ` (${this.t(`flotte-Job-error-${j.error}`)})` : ""));
      }
      box.replaceChildren(el("h4", {}, this.t("flotte-ui-last-inputs")), list);
    } catch {
      // without the right to read jobs the list stays empty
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
    const max = el("input", { type: "number", min: "1", max: "64", value: "10", "aria-label": this.t("flotte-ui-max-agents") }) as HTMLInputElement;
    const create = el("section", { class: "flotte-create" }, el("h3", {}, this.t("flotte-ui-create-fleet")),
      el("label", {}, this.t("flotte-ui-fleet-name"), " ", name), el("label", {}, this.t("flotte-ui-max-agents"), " ", max),
      el("button", { type: "button", "data-do": "create", onclick: () => void this.act("createFleet", { name: name.value.trim(), maxAgents: Number(max.value) }) }, this.t("flotte-ui-create-fleet")));
    const list = el("div", {});
    for (const f of d.fleets) list.append(this.fleet(f));
    if (d.fleets.length === 0) list.append(el("p", {}, this.t("flotte-ui-no-fleets")));
    this.replaceChildren(this.note, create, list);
  }

  private fleet(f: FleetView): HTMLElement {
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
          el("button", { type: "button", "data-do": "link", onclick: () => void this.act("linkAccount", { agent: a.id, account: acct.value.trim() }) }, this.t("flotte-ui-link-account"))),
        a.state === "active" ? el("button", { type: "button", "data-do": "remove", onclick: () => { if (confirm(this.t("flotte-ui-remove-confirm"))) void this.act("removeAgent", { agent: a.id }); } }, this.t("flotte-ui-remove")) : ""));
    }
    box.append(agents);
    return box;
  }
}

if (!customElements.get("flotte-main")) customElements.define("flotte-main", FlotteMain);
if (!customElements.get("flotte-fleets")) customElements.define("flotte-fleets", FlotteFleets);
