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
];
export const carriers: CarrierDef[] = [ { name: "system", profiles: ["agentKeeper"] } ];
type Op = OperationDef & { directOnly?: boolean; humanOnly?: boolean; secretResult?: boolean };
export const operations: Op[] = [
  /** A new agent account `{name}` for the person who asks, who becomes its sponsor. */
  { name: "createAgent", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** A redemption code `{account, ttl}` (minutes, 1 to 60) for the account's sponsor. */
  { name: "issueCode", impersonates: ["system"], directOnly: true, humanOnly: true, secretResult: true },
  /** Ends the tokens and the open code of `{account}`. */
  { name: "revokeTokens", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** Switches `{account}` off (`active: false`) or on again (`active: true`). */
  { name: "switchAccount", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** Passes `{account}` to `{sponsor}`; only for a person with the guardian role. */
  { name: "setSponsor", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** The state of `{account}` for its sponsor. */
  { name: "accountInfo", impersonates: ["system"], directOnly: true, humanOnly: true },
];
