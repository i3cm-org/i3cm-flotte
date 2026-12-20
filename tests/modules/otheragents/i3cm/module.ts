// SPDX-License-Identifier: Apache-2.0
import type { ProfileDef, OperationDef, CarrierDef } from "@i3cm/lib";

/** Test module, never shipped: it makes agent accounts for the person who asks, so that the fleet
 * module can be tried with an agent account another module made (`origin` `module:otheragents`)
 * on a real kernel. Its code is in `ops/`, after the example module of the kernel repository. */
export const module = { name: "otheragents", requires: ["base"], version: "0.1.0" };
export const rooms = ["otheragents", "otheragents/agents"];
export const profiles: ProfileDef[] = [
  /** Reads and deletes the agent accounts of the module, in the room where it puts them. */
  { name: "agentKeeper", rights: [ { sign: "+", art: ["read", "delete"], types: ["base:AgentAccount"], room: "otheragents/agents" } ] },
  /** Makes and ends assignments in the room of the agent accounts (the sponsor's read right). */
  { name: "sponsorGranter", rights: [ { sign: "+", art: ["grant"], types: ["base:Assignment"], room: "otheragents/agents" } ] },
  /** The sponsor's read right on agent accounts, assigned by the carrier at `otheragents/agents`
   * (no fixed room: it acts where it is assigned). It passes on no rights. */
  { name: "sponsor", assign: "data", rights: [ { sign: "+", art: ["read"], types: ["base:AgentAccount"] } ] },
];
export const carriers: CarrierDef[] = [ { name: "system", profiles: ["agentKeeper", "sponsorGranter"] } ];
type Op = OperationDef & { directOnly?: boolean; humanOnly?: boolean; secretResult?: boolean };
export const operations: Op[] = [
  /** A new agent account `{name}` for the person who asks, who becomes its sponsor and gets the
   * profile `sponsor` at `otheragents/agents` unless they read the account already. */
  { name: "createAgent", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** A redemption code `{account, ttl}` (minutes, 1 to 60) for the account's sponsor. */
  { name: "issueCode", impersonates: ["system"], directOnly: true, humanOnly: true, secretResult: true },
  /** Ends the tokens and the open code of `{account}`. */
  { name: "revokeTokens", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** Switches `{account}` off (`active: false`) or on again (`active: true`). */
  { name: "switchAccount", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** Passes `{account}` to `{sponsor}` and gives the new sponsor the profile `sponsor`; only for a
   * person with the guardian role. */
  { name: "setSponsor", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** The state of `{account}`, only for its sponsor or a person with the guardian role (read on
   * the caller's own handle, so the kernel decides). */
  { name: "accountInfo", directOnly: true, humanOnly: true },
];
