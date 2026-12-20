# Test module `otheragents`

Never part of the fleet module's package. It makes agent accounts whose `origin` is
`module:otheragents`, so that binding an agent account another module made (`linkAccount`), and
delivering its code (`deliverCode`), can be tried on a real kernel without the messaging module.

## Operations

All are `directOnly` and `humanOnly` (a person's own request, `i3cm op otheragents <op>`); the
kernel answers `createAgent`, `issueCode`, switching on and `setSponsor` only to a person asking
with a token not made in a browser session (`agent.token_required` otherwise).

| Operation | Parameters | Who may call it | What it does |
|---|---|---|---|
| `createAgent` | `{name}` | any person | A new agent account in the room `otheragents/agents`; the caller becomes its sponsor and gets the read right below. Answers `{"account"}`. |
| `issueCode` | `{account, ttl}` (minutes, 1 to 60, default 60) | the sponsor (kernel: `agent.not_sponsor`) | A redemption code. Marked `secretResult`. Answers the kernel's answer unchanged, `{"invitation", "secret", "expires"}`: the code is the value of `secret`. |
| `revokeTokens` | `{account}` | any person | Ends the account's tokens and its open code. Answers `{"revoked"}`, the number of tokens that were valid. |
| `switchAccount` | `{account, active}` | switching off: any person; on: the sponsor (kernel) | `active: false` switches the account off, `active: true` on again (only if the module switched it off). |
| `setSponsor` | `{account, sponsor}` | a person with the guardian role (kernel: `rights.denied`, `reason` `guardian`) | Passes the account to `sponsor` and gives the new sponsor the read right below. |
| `accountInfo` | `{account}` | the sponsor or a person with the guardian role | The kernel's `account-info`, on the caller's own handle. Anyone else gets `agent.not_found` (404). |

`revokeTokens` and `switchAccount` (off) act as the module's carrier and check nothing
themselves; this is a test module, not a model for a shipped one.

`accountInfo` reads on the caller's own handle, not as the carrier: there the kernel answers
only the account's sponsor and the guardian role, while the carrier's handle would answer
everyone. The operation therefore does not impersonate the carrier.

## The sponsor's read right

The kernel makes the sponsor neither a holder of rights on the account nor its reader: an agent
account a module makes starts without assignments, and rights come only from assignments. So the
module gives the sponsor one:

- The profile `otheragents:sponsor` holds `read` on `base:AgentAccount`, without a fixed room, so
  it acts at the room where it is assigned. It passes on no rights.
- In `createAgent`, after the account is made, the module asks on the caller's own handle whether
  the caller may read the new account. If not, the carrier `system` assigns
  `otheragents:sponsor` at `otheragents/agents` to the caller, in the same order. A sponsor who
  already holds that assignment (from an earlier `createAgent`), or another read right at the
  room, gets no second one.
- `setSponsor` assigns the same profile to the new sponsor, without that check (the new sponsor
  makes no request here); a second assignment of the profile gives nothing more. The former
  sponsor keeps theirs.
- For this the carrier holds `grant` on `base:Assignment` at `otheragents/agents` (profile
  `otheragents:sponsorGranter`) next to `read` and `delete` on `base:AgentAccount` there
  (`otheragents:agentKeeper`): the kernel lets an actor hand on only rights it holds at that room
  itself.
- The assignment's holder is a person, not the agent account, so the kernel's limits on the
  assignments of a module's agent accounts do not apply to it. The kernel marks it `origin`
  `module:otheragents`; whoever holds `grant` there (an administrator, the carrier) can end it.

The right acts on the whole room: every sponsor reads every agent account of this module, not
only their own. That is enough for a test module, all of whose accounts lie in one room; a
module that must keep sponsors apart puts each account (or each sponsor's accounts) into a room
of its own below `otheragents/agents` and assigns the profile there.

If the kernel refuses the assignment, `createAgent` (or `setSponsor`) fails as a whole and makes
no account. A tenant administrator can then give each sponsor `base:reader` at
`otheragents/agents` by hand instead, and drop the profile from this module.

## Build and install

Build the component for `wasm32-wasip2` in `ops/` (`cargo build --release --target
wasm32-wasip2`) and install it with `i3cm/` as a module directory next to the fleet module.

## Licence

Apache License 2.0, like this repository. The component is derived from
`examples/example-module/ops` of the i3cm kernel repository (github.com/i3cm-org/i3cm-base, tag
v0.12.8), under the same licence; the template carries no copyright line and no NOTICE file.
