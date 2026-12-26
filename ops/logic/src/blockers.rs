// SPDX-License-Identifier: Apache-2.0
//! What outside the module still points to an object an operation is about to have deleted.
//!
//! From kernel 0.13.0-beta.1 on a reference protects its target: an order that deletes what a live
//! object outside it points to is refused at its end (`object.referenced`), after the module's code. For
//! an agent that would be when its home is gone already. So the operations ask before they write
//! anything, with the kernel's function `blockers`, and refuse in the module's own words.
//!
//! Whether there is such a reference the module's carrier tells: it knows also that there are some it
//! does not read. Which ones the answer names is asked again as the caller, who may learn of no object
//! through this that they do not read.

use serde_json::{Value, json};

use crate::ops::Ctx;
use crate::units::{look, passing};
use crate::{Host, error, error_id};

/// Refuses while something outside points to the agent, its session, its snapshot or its room, or
/// something of someone else lies in the room.
pub fn agent(caller: &dyn Host, sys: &dyn Host, ctx: &Ctx) -> Result<(), String> {
    let mut ids: Vec<String> = ctx.screen_id.iter().cloned().collect();
    // in the order in which each is free of the one before
    ids.extend([&ctx.session_id, &ctx.agent_id, &ctx.agent_room].map(String::clone));
    let own = |b: &Value| ids.contains(&text(b, "object"));
    // the deletion comes when the home is gone: what the kernel refuses for want of a right counts too
    let Some(mut found) = ask(caller, sys, &ids, own, true)? else {
        return Ok(());
    };
    if hidden_reason(&found) {
        return Err(unavailable(
            json!({ "agent": ctx.agent_id }),
            "Try again in a moment: mostly somebody holds one of the objects. When it stays so, a tenant administrator can see more of what is in the way. Only then call again with `probe: false`: the agent's home is removed for good, and the agent itself stays `removing` until nothing is in the way.",
        ));
    }
    found["agent"] = json!(ctx.agent_id);
    Err(error(
        "flotte.agent_referenced",
        409,
        "something else stands in the way of deleting the agent, such as a reference to it, so nothing was changed",
        "Have the references in params ended where they are, then try again; `kernelError` names another reason, such as objects in the agent's room (`room.not_empty`). Or call again with `probe: false`: the agent's home is removed then, and the agent itself stays `removing` until nothing is in the way.",
        found,
    ))
}

/// Refuses while something but the agent and its session points to the account that is to be deleted.
/// `keep`: how the caller has the account kept instead.
pub fn account(
    caller: &dyn Host,
    sys: &dyn Host,
    ctx: &Ctx,
    account: &str,
    keep: &str,
) -> Result<(), String> {
    // the references the operation ends itself, before it deletes the account
    let own = |b: &Value| {
        let of = [
            (&ctx.agent_id, crate::AGENT),
            (&ctx.session_id, crate::SESSION),
        ];
        text(b, "field") == "account"
            && of.contains(&(&text(b, "object"), text(b, "type").as_str()))
    };
    // the deletion is in the same order: a missing right is told there, and nothing is changed
    let Some(mut found) = ask(caller, sys, &[account.to_string()], own, false)? else {
        return Ok(());
    };
    if hidden_reason(&found) {
        return Err(unavailable(
            json!({ "agent": ctx.agent_id, "account": account }),
            &format!(
                "Try again in a moment: mostly somebody holds the account. When it stays so, a tenant administrator can see more of what is in the way, or keep the account, switched off: `{keep}: \"keep\"`."
            ),
        ));
    }
    found["agent"] = json!(ctx.agent_id);
    found["account"] = json!(account);
    Err(error(
        "flotte.account_referenced",
        409,
        "something else stands in the way of deleting the agent's account, such as a reference to it, so nothing was changed",
        &format!(
            "Have the references in params ended where they are, then try again; `kernelError` names another reason. Or keep the account, switched off: `{keep}: \"keep\"`."
        ),
        found,
    ))
}

/// The kernel's error when it does not say what is in the way: the reason concerns something the carrier
/// does not read.
const HIDDEN_REASON: &str = "blockers.unavailable";

fn hidden_reason(found: &Value) -> bool {
    text(found, "kernelError") == HIDDEN_REASON
}

/// It cannot be told whether something points to the objects. That is no reference: most often it
/// passes, so the refusal does not speak of one.
fn unavailable(mut params: Value, hint: &str) -> String {
    params["kernelError"] = json!(HIDDEN_REASON);
    error(
        "flotte.probe_unavailable",
        409,
        "it cannot be told right now what stands in the way of the deletion, so nothing was changed",
        hint,
        params,
    )
}

fn text(b: &Value, k: &str) -> String {
    b.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// The answer of the kernel without the references that are `own`: those it names, and whether there
/// are others.
fn others(r: &Value, own: impl Fn(&Value) -> bool) -> (Vec<Value>, bool) {
    let all: Vec<Value> = r
        .get("blockers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total = r.get("total").and_then(Value::as_u64).unwrap_or(0);
    let is = |k: &str| r.get(k) == Some(&json!(true));
    let more = is("more_hidden") || is("total_capped") || total > all.len() as u64;
    (all.into_iter().filter(|b| !own(b)).collect(), more)
}

/// The `params` of the refusal, in the form of the kernel's `object.referenced`; `None` when nothing
/// is in the way. `more_hidden`: there are, or may be, others the caller does not read.
///
/// What passes by itself (somebody holds an object) is the operation's error: the same call goes
/// through later. An object that is not there says nothing; the deletion itself then tells. Any other
/// refusal is one the deletion would meet as well, a missing right only where `rights` says that it counts.
fn ask(
    caller: &dyn Host,
    sys: &dyn Host,
    ids: &[String],
    own: impl Fn(&Value) -> bool,
    rights: bool,
) -> Result<Option<Value>, String> {
    let r = match sys.blockers(ids) {
        Ok(r) => r,
        Err(e) if passing(&e) => return Err(e),
        Err(e) => {
            let id = error_id(&e);
            if id == "object.not_found" || (!rights && id.starts_with("rights.")) {
                return Ok(None);
            }
            return Ok(Some(
                json!({ "blockers": [], "total": 0, "more_hidden": true, "kernelError": id }),
            ));
        }
    };
    let settings = r.get("hidden_settings") == Some(&json!(true));
    let (seen, hidden) = others(&r, &own);
    if seen.is_empty() && !hidden && !settings {
        return Ok(None);
    }
    let mut theirs = Vec::new();
    for id in ids {
        if look(caller, id)?.is_some() {
            theirs.push(id.clone());
        }
    }
    // the room of an agent comes last, and is empty only once all the others are gone
    if theirs.len() < ids.len() && theirs.last() == ids.last() {
        theirs.pop();
    }
    let (named, more) = match caller.blockers(&theirs) {
        Ok(r) if !theirs.is_empty() => others(&r, &own),
        _ => (Vec::new(), true),
    };
    // asked for all of it, the caller's answer says itself whether there are more
    let whole = theirs.len() == ids.len();
    let told = |b: &Value| {
        let same = |n: &Value| ["object", "type", "field"].iter().all(|k| n[*k] == b[*k]);
        named.iter().any(same)
    };
    let more = more || (!whole && (hidden || !seen.iter().all(told)));
    let mut out = json!({ "blockers": named, "total": named.len(), "more_hidden": more });
    if settings {
        out["hidden_settings"] = json!(true);
    }
    Ok(Some(out))
}
