// SPDX-License-Identifier: Apache-2.0
//! Test module `otheragents`: agent accounts of a module other than flotte, for the person who
//! asks. Built against `i3cm:module@0.11.0` (the copy in the fleet module's `ops/wit`).
//!
//! Derived from `examples/example-module/ops/src/lib.rs` of the i3cm kernel repository
//! (github.com/i3cm-org/i3cm-base, tag v0.12.8), licensed under the Apache License 2.0 (its
//! `examples/example-module/LICENSE`; the template carries no copyright line and no NOTICE
//! file). Changed: only the agent account actions, as operations of their own.

wit_bindgen::generate!({ path: "../../../../ops/wit", world: "module" });

use serde_json::{Value, json};

struct OtherAgents;

impl Guest for OtherAgents {
    fn run(conn: &Connection, op: String, params: String) -> Result<String, String> {
        let args: Value = serde_json::from_str(&params).unwrap_or(Value::Null);
        let s = |k: &str| args[k].as_str().unwrap_or_default().to_string();
        let sys = conn.impersonate("system")?;
        match op.as_str() {
            "createAgent" => Ok(json!({
                "account": sys.create_agent_account(&s("name"), "otheragents/agents")?
            })
            .to_string()),
            "issueCode" => {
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
                sys.set_sponsor(&s("account"), &s("sponsor"))?;
                Ok("{}".into())
            }
            "accountInfo" => sys.account_info(&s("account")),
            other => Err(json!({
                "error_id": "otheragents.unknown_operation", "status": 404,
                "description": "no such operation", "params": { "op": other }
            })
            .to_string()),
        }
    }
}

export!(OtherAgents);
