//! Test module `otheragents`: agent accounts of a module other than flotte, for the person who
//! asks. Built after the example module of the kernel repository (Apache-2.0), against
//! `i3cm:module@0.11.0` (the copy in the fleet module's `ops/wit`).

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
