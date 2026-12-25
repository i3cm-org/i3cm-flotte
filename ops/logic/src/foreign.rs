// SPDX-License-Identifier: Apache-2.0
//! Types of other modules at the module's objects.
//!
//! Kernel 0.13.0-alpha.4 answers an end of an object by its bare name. When two types of the object
//! have an end of that name, it answers the one of the type whose name sorts first, and says nothing of
//! it. A type of another module with an end `account` at an agent can thus hide the agent's account,
//! and an agent without an account is what `removeAgent` and `createAccount` would then see. No type is
//! needed at the module's objects but its own and those of the tasks module at agents and fleets, whose
//! ends have other names. So `guard` lets nobody attach any other ([`refused`]), and an object that
//! carries one all the same (attached before 0.8.4, or along with another type, where no hook runs) is
//! not read for what it points to: operations refuse ([`foreign_type`]), schedules pass it over.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::ops::module_room;
use crate::units::look;
use crate::{
    ADMIN_RIGHT, AGENT, FLEET, Host, SCREEN, SESSION, attr_str, error, error_id, first_ref,
    has_type, id_of, query_all, refs,
};

/// The objects this is about.
const OBJECTS: [&str; 4] = [FLEET, AGENT, SESSION, SCREEN];

/// The types of other modules an object of the module carries, by name; none for any other object.
/// The carrier sees every type at its objects (its profile reads `*` there), but none of a module that
/// is switched off in the tenant ([`account_of`] sees what such a one hides).
pub fn types_at(o: &Value) -> Vec<String> {
    if !OBJECTS.iter().any(|t| has_type(o, t)) {
        return Vec::new();
    }
    let name = |t: &Value| t.get("type").or(Some(t))?.as_str().map(String::from);
    let types = o.get("types").and_then(Value::as_array);
    let mut out: Vec<String> = types
        .into_iter()
        .flatten()
        .filter_map(name)
        .filter(|t| !t.starts_with("flotte:") && !t.starts_with("tasks:"))
        .collect();
    out.sort();
    out
}

/// Whether an object cannot be read for what it points to.
pub fn at(o: &Value) -> bool {
    !types_at(o).is_empty()
}

/// 409 `flotte.foreign_type`, for an object with [`types_at`]. Without a type the reader sees, the
/// type belongs to a module that is switched off.
pub fn foreign_type(id: &str, types: &[String]) -> String {
    let hint = if types.is_empty() {
        "The type belongs to a module that is switched off: have a tenant administrator switch it on, detach its type from the object in params, then try again."
    } else {
        "Have the types in params detached from the object there (an order with `detach`), then try again."
    };
    error(
        "flotte.foreign_type",
        409,
        "a type of another module hangs at an object of the fleets, so what the object points to cannot be told for sure",
        hint,
        json!({ "object": id, "types": types }),
    )
}

/// The error as the caller may see it. The carrier found the type; the kernel names a type only to who may
/// read it. So only a fleet administrator learns the names, anybody else whom to ask.
pub fn told(caller: &dyn Host, sys: Option<&dyn Host>, e: String) -> String {
    let Some(sys) = sys.filter(|_| error_id(&e) == "flotte.foreign_type") else {
        return e;
    };
    if module_room(sys).and_then(|r| caller.may(&r, &format!("create@{ADMIN_RIGHT}"))) == Ok(true) {
        return e;
    }
    error(
        "flotte.foreign_type",
        409,
        "a type of another module hangs at an object of the fleets, so what the object points to cannot be told for sure",
        "Ask whoever administers the fleet: they see the type and can have it detached.",
        json!({}),
    )
}

/// The object, unless it carries a type of another module.
pub fn clean(o: Value) -> Result<Value, String> {
    match types_at(&o) {
        t if t.is_empty() => Ok(o),
        t => Err(foreign_type(&id_of(&o), &t)),
    }
}

/// Of the module's objects as a schedule read them, those it passes over, by id: each with a type of
/// another module, each agent whose fleet or session has one, and each session of such an agent.
pub fn unsure<'a>(
    fleets: &'a [Value],
    sessions: impl Iterator<Item = &'a Value> + Clone,
    agents: &'a [Value],
) -> BTreeSet<String> {
    let all = fleets.iter().chain(sessions.clone()).chain(agents);
    let mut out: BTreeSet<String> = all.filter(|o| at(o)).map(id_of).collect();
    for a in agents {
        let near = |end| first_ref(a, end).is_some_and(|x| out.contains(&x));
        if near("fleet") || near("session") {
            out.insert(id_of(a));
        }
    }
    for s in sessions {
        if first_ref(s, "agent").is_some_and(|a| out.contains(&a)) {
            out.insert(id_of(s));
        }
    }
    out
}

/// What `guard` says to a type being attached to one of the module's objects (`host`). Those of the
/// module have hooks of their own (`create`), and its failure type only the kernel attaches. Types of the
/// tasks module pass at agents and fleets; elsewhere only beside a task from before (`has_task`), as that
/// module puts its own marks there.
pub fn refused(
    host: &str,
    name: &str,
    id: &Value,
    has_task: impl FnOnce() -> bool,
) -> Result<(), String> {
    let task = name.starts_with("tasks:") && ([AGENT, FLEET].contains(&host) || has_task());
    if task || name.starts_with("flotte:") {
        return Ok(());
    }
    Err(error(
        "flotte.type_refused",
        422,
        "types of other modules do not attach to the objects of the fleets",
        "Attach the type to an object of its own module and point from there to the agent or the fleet.",
        json!({ "object": id, "host": host, "type": name }),
    ))
}

/// The account of an agent, from the agent and its session. The session keeps a copy of the account's
/// id: where the two differ, the account itself tells whether the agent is still linked to it. An error
/// when the agent does not say what the account says.
pub fn account_of(h: &dyn Host, agent: &Value, session: &Value) -> Result<Option<String>, String> {
    let account = first_ref(agent, "account");
    let copy = attr_str(session, SESSION, "accountId");
    if copy.is_empty() || account.as_deref() == Some(copy.as_str()) {
        return Ok(account);
    }
    let hidden = account.is_some() || linked(h, &copy, &id_of(agent))? == Some(true);
    if hidden && attr_str(agent, AGENT, "state") != "removing" {
        return Err(foreign_type(&id_of(agent), &[]));
    }
    Ok(account)
}

/// Whether an account says that it is this agent's; `None` for an account the carrier does not read.
pub fn linked(h: &dyn Host, account: &str, agent: &str) -> Result<Option<bool>, String> {
    Ok(look(h, account)?.map(|a| refs(&a, "flotteAgent").iter().any(|x| x == agent)))
}

/// Before the account of an agent is ended, replaced or made: an error when the accounts say something
/// else than the agent. The one it names must name it, so that never the account of another agent goes.
/// Where it names none, none may name it. What the agent and the session kept of an account does not tell for
/// sure: versions before 0.8.4 emptied the copy when the account was hidden, and those before 0.4.2 kept no origin.
pub fn sure_of(h: &dyn Host, account: Option<&str>, agent: &Value) -> Result<(), String> {
    let id = id_of(agent);
    let sure = match account {
        Some(a) => linked(h, a, &id)? != Some(false),
        None => {
            let all = json!({ "references": true, "limit": 500 });
            let accounts = query_all(h, "base:AgentAccount", all)?;
            let ours = |a: &Value| refs(a, "flotteAgent").contains(&id);
            !accounts.iter().any(ours)
        }
    };
    if sure {
        return Ok(());
    }
    Err(foreign_type(&id, &[]))
}
