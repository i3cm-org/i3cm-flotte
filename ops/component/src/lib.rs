// SPDX-License-Identifier: Apache-2.0
//! The flotte module's code as a WebAssembly component (world `i3cm:module`): dispatches
//! operations by name to `flotte-logic`, with the kernel's connection as host.

wit_bindgen::generate!({ path: "../wit", world: "module" });

use flotte_logic::{Host, dispatch, error, op_def, order_in};
use serde_json::{Value, json};

struct Flotte;

/// The kernel's connection of the call, or a handle of the module's carrier.
struct Kernel<'a>(&'a Connection);

fn parse(text: Result<String, String>) -> Result<Value, String> {
    serde_json::from_str(&text?).map_err(|e| e.to_string())
}

impl Host for Kernel<'_> {
    fn me(&self) -> String {
        self.0.me()
    }
    fn get(&self, id: &str) -> Result<Value, String> {
        parse(self.0.get(id))
    }
    fn query(&self, t: &str, filter: &Value) -> Result<Value, String> {
        parse(self.0.query(t, &filter.to_string()))
    }
    fn ends(&self, id: &str, end: &str, offset: u32, limit: u32) -> Result<Vec<String>, String> {
        let v = parse(self.0.ends(id, end, offset, limit))?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default())
    }
    fn order(&self, ops: &Value) -> Result<Value, String> {
        parse(self.0.order(&ops.to_string()))
    }
    fn text(&self, id: &str, text_type: &str) -> Result<String, String> {
        self.0.text(id, text_type)
    }
    fn may(&self, id: &str, art: &str) -> Result<bool, String> {
        self.0.may(id, art, None)
    }
    fn rooms(&self) -> Result<Value, String> {
        parse(self.0.rooms())
    }
    fn now_ms(&self) -> Result<i64, String> {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?;
        Ok(since.as_millis() as i64)
    }
    fn create_agent_account(&self, name: &str, room: &str) -> Result<String, String> {
        self.0.create_agent_account(name, room)
    }
    fn issue_redeem_code(&self, account: &str, ttl_minutes: u32) -> Result<Value, String> {
        parse(self.0.issue_redeem_code(account, ttl_minutes))
    }
    fn revoke_tokens(&self, account: &str) -> Result<u32, String> {
        self.0.revoke_tokens(account)
    }
    fn deactivate_account(&self, account: &str) -> Result<(), String> {
        self.0.deactivate_account(account)
    }
    fn account_info(&self, account: &str) -> Result<Value, String> {
        parse(self.0.account_info(account))
    }
    fn blockers(&self, ids: &[String]) -> Result<Value, String> {
        parse(self.0.blockers(ids))
    }
    fn generator(&self, request: &Value) -> Result<Value, String> {
        parse(self.0.generator(&request.to_string()))
    }
    fn begin_transaction(&self, request: &Value) -> Result<Value, String> {
        parse(self.0.begin_transaction(&request.to_string()))
    }
    fn order_in(&self, tx: &str, ops: &Value) -> Result<Value, String> {
        parse(self.0.order(&order_in(tx, ops).to_string()))
    }
    fn end_transaction(&self, tx: &str, request: &Value) -> Result<Value, String> {
        parse(self.0.end_transaction(tx, &request.to_string()))
    }
    fn rollback_transaction(&self, tx: &str) -> Result<Value, String> {
        parse(self.0.rollback_transaction(tx))
    }
    fn transaction_lock(&self, tx: &str, request: &Value) -> Result<Value, String> {
        parse(self.0.transaction_lock(tx, &request.to_string()))
    }
    fn transactions(&self, request: &Value) -> Result<Value, String> {
        parse(self.0.transactions(&request.to_string()))
    }
}

impl Guest for Flotte {
    fn run(conn: &Connection, op: String, params: String) -> Result<String, String> {
        let p: Value = match serde_json::from_str(&params) {
            Ok(v @ Value::Object(_)) => v,
            Ok(Value::Null) => json!({}),
            _ => {
                return Err(error(
                    "flotte.bad_parameters",
                    400,
                    "the parameters are a JSON object",
                    "Send a JSON object as the request body.",
                    json!({}),
                ));
            }
        };
        let caller = Kernel(conn);
        // operations that write act as the module's carrier, as `module.ts` declares them
        let out = if op_def(&op).is_some_and(|d| d.impersonates) {
            let carrier = conn.impersonate("system")?;
            let sys = Kernel(&carrier);
            dispatch(&op, &caller, Some(&sys), &p)
        } else {
            dispatch(&op, &caller, None, &p)
        };
        out.map(|v| v.to_string())
    }
}

export!(Flotte);
