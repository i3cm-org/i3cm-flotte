// SPDX-License-Identifier: Apache-2.0
//! Test module `otheragents`: agent accounts of a module other than flotte, for the person who
//! asks. Built against `i3cm:module@0.13.0` (the copy in the fleet module's `ops/wit`).
//!
//! Derived from `examples/example-module/ops/src/lib.rs` of the i3cm kernel repository
//! (github.com/i3cm-org/i3cm-base, tag v0.12.8), licensed under the Apache License 2.0 (its
//! `examples/example-module/LICENSE`; the template carries no copyright line and no NOTICE
//! file). Changed: only the agent account actions, as operations of their own.

wit_bindgen::generate!({ path: "../../../../ops/wit", world: "module" });

use serde_json::{Value, json};

struct OtherAgents;

/// Where the module puts its agent accounts, and where the sponsor's read right acts.
const AGENTS_ROOM: &str = "otheragents/agents";
/// The profile that lets a sponsor read the agent accounts in [`AGENTS_ROOM`].
const SPONSOR_PROFILE: &str = "otheragents:sponsor";

/// As the carrier `sys`, assigns [`SPONSOR_PROFILE`] at [`AGENTS_ROOM`] to `holder` (the kernel
/// marks it `origin` `module:otheragents`); a refusal aborts the whole order.
fn grant_sponsor_read(sys: &Connection, holder: &str) -> Result<(), String> {
    let ops = json!([
        { "op": "create", "ref": "a", "room": AGENTS_ROOM,
          "types": { "base:Assignment": { "profile": SPONSOR_PROFILE } } },
        { "op": "link", "reference": "base:Assignment.holder", "from": "a", "to": holder }
    ]);
    sys.order(&ops.to_string()).map(|_| ())
}

impl Guest for OtherAgents {
    fn run(conn: &Connection, op: String, params: String) -> Result<String, String> {
        let args: Value = serde_json::from_str(&params).unwrap_or(Value::Null);
        let s = |k: &str| args[k].as_str().unwrap_or_default().to_string();
        // On the caller's own handle the kernel answers only the account's sponsor and the
        // guardian role (`agent.not_found` for anyone else); the carrier would answer everyone.
        if op == "accountInfo" {
            return conn.account_info(&s("account"));
        }
        let sys = conn.impersonate("system")?;
        match op.as_str() {
            "createAgent" => {
                let account = sys.create_agent_account(&s("name"), AGENTS_ROOM)?;
                // The sponsor reads the account: through an earlier assignment of this profile
                // (or another right at the room); otherwise the carrier assigns it now.
                if !conn.may(&account, "read", None).unwrap_or(false) {
                    grant_sponsor_read(&sys, &conn.me())?;
                }
                Ok(json!({ "account": account }).to_string())
            }
            "issueCode" => {
                // The kernel's answer unchanged: `{invitation, secret, expires}`.
                let ttl = args["ttl"].as_u64().unwrap_or(60).clamp(1, 60) as u32;
                sys.issue_redeem_code(&s("account"), ttl)
            }
            "revokeTokens" => {
                Ok(json!({ "revoked": sys.revoke_tokens(&s("account"))? }).to_string())
            }
            "switchAccount" => {
                if args["active"].as_bool() == Some(true) {
                    sys.activate_account(&s("account"))?;
                } else {
                    sys.deactivate_account(&s("account"))?;
                }
                Ok("{}".into())
            }
            "setSponsor" => {
                let sponsor = s("sponsor");
                sys.set_sponsor(&s("account"), &sponsor)?;
                // The new sponsor reads the account too (a second assignment of the same
                // profile, should the new sponsor already hold one, gives nothing more).
                grant_sponsor_read(&sys, &sponsor)?;
                Ok("{}".into())
            }
            other => Err(json!({
                "error_id": "otheragents.unknown_operation", "status": 404,
                "description": "no such operation", "params": { "op": other }
            })
            .to_string()),
        }
    }
}

export!(OtherAgents);
