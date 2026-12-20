# Test module `otheragents`

Never part of the fleet module's package. It makes agent accounts whose `origin` is
`module:otheragents`, so that binding an agent account another module made (`linkAccount`), and
delivering its code (`deliverCode`), can be tried on a real kernel without the messaging module.

Operations (all `directOnly` and `humanOnly`, called with `i3cm op otheragents <op>`):
`createAgent {name}`, `issueCode {account, ttl}` (minutes, 1 to 60), `revokeTokens {account}`,
`switchAccount {account, active}`, `setSponsor {account, sponsor}` (guardian role),
`accountInfo {account}`.

Build the component for `wasm32-wasip2` in `ops/` (`cargo build --release --target
wasm32-wasip2`) and install it with `i3cm/` as a module directory next to the fleet module.

## Licence

Apache License 2.0, like this repository. The component is derived from
`examples/example-module/ops` of the i3cm kernel repository (github.com/i3cm-org/i3cm-base, tag
v0.12.8), under the same licence; the template carries no copyright line and no NOTICE file.
