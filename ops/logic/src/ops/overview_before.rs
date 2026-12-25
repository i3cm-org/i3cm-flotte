// SPDX-License-Identifier: Apache-2.0
//! `overview` as version 0.8.1 answered it, reading every agent and session one by one: the measure
//! for the tests. The simulated kernel compares both answers at every call of `overview`
//! ([`crate::sim`]), and `tests/overview.rs` for every kind of caller. Not part of the module; when an
//! answer is to change on purpose, change it here too.
//!
//! The simulated kernel does not know one rule of the real one: an object can be read alone by whoever
//! reads any part of it, while a list has it only for whoever reads the part of the listed type. In the
//! simulation both are the same, so `tests/overview.rs` leaves objects out of the lists instead.

use super::*;

/// The session part of an overview entry, with the actions the caller may take, each asked as its
/// operation asks.
///
/// `rights`: the pane assignments the caller reads (tenant administrators do), asked for once and
/// only when a session's holders are shown. One that acts here without a place in `holders` is
/// listed too: `recorded` false, and `byHand`, or `origin` for one the kernel or another module made;
/// the module ends neither.
fn session_entry(
    caller: &dyn Host,
    own: Own,
    rights: &std::cell::OnceCell<Vec<PaneRight>>,
    entry: &mut Value,
    sid: &str,
    s: &Value,
    t: i64,
) {
    let state = attr_str(s, SESSION, "state");
    let since = attr_time(s, SESSION, "stateSince");
    let shares = may_share(caller, sid).unwrap_or(false);
    // the operations on an agent refuse a caller who does not read it
    let agent = first_ref(s, "agent").is_some_and(|a| caller.get(&a).is_ok());
    let screen_ok = first_ref(s, "screen").is_some_and(|sc| caller.get(&sc).is_ok());
    let held = shares.then(|| {
        let mut out: Vec<Value> = holders(s)
            .iter()
            .map(|h| json!({ "mode": h.mode, "account": h.account }))
            .collect();
        // whoever may not list assignments sees the recorded ones
        let rights = rights.get_or_init(|| pane_rights(caller).unwrap_or_default());
        let seen = unrecorded(rights, s);
        let seen = seen.iter().filter(|r| !r.holder.account.is_empty());
        out.extend(seen.map(|r| {
            let mut e = json!({ "mode": r.holder.mode, "account": r.holder.account, "recorded": false, "byHand": r.by_hand() });
            if !r.ours() && !r.by_hand() {
                e["origin"] = json!(r.origin);
            }
            e
        }));
        out
    });
    entry["session"] = json!({
        "id": sid, "state": state, "stateSince": since.map(time::iso),
        "mailSince": attr(s, SESSION, "mailSince"), "startedBy": attr(s, SESSION, "starter"),
        "startedAt": attr(s, SESSION, "startedAt"),
        // a start still pending after 30 s: the drone does not answer
        "droneSilent": state == "starting" && since.is_some_and(|x| t - x > rules::KEYS_TTL_MS),
        "holders": held,
    });
    let id = attr_str(s, SESSION, "accountId");
    if entry.get("account").is_none_or(Value::is_null) {
        entry["account"] = if id.is_empty() {
            Value::Null
        } else {
            json!(id)
        };
    }
    // registered: the agent linked its session itself. The link shows only to a caller who
    // reads the account; for others it stays unknown (null).
    entry["registered"] = if id.is_empty() {
        json!(false)
    } else if first_ref(s, "account").as_deref() == Some(id.as_str()) {
        json!(true)
    } else if caller.me() == id || caller.get(&id).is_ok() {
        json!(false)
    } else {
        Value::Null
    };
    entry["canStart"] = json!(agent && own.starts && may_start(caller, sid).unwrap_or(false));
    entry["canStop"] = json!(agent && may_stop(caller, sid).unwrap_or(false));
    entry["canShare"] = json!(agent && own.person && shares);
    // asked as `sendKeys` asks: `write` on the session's own type, and never the agent's account
    // at its own pane (it holds that right only to register the pane)
    let own_pane = caller.me() == attr_str(s, SESSION, "accountId");
    entry["canWrite"] = json!(!own_pane && caller.may(sid, WRITE_SESSION).unwrap_or(false));
    // kept for callers of earlier versions: no part on the session blocks typing any more
    entry["writeBlockedBy"] = json!([]);
    entry["canScreen"] = json!(screen_ok);
    // the job under way or the last one, for readers of the session's job part
    entry["job"] = match job::read(s, Part::Run) {
        Some(j) => json!({
            "kind": j.kind, "state": j.state.as_str(), "seq": j.seq,
            "requestedAt": j.requested_at,
            "closedAt": j.times.closed.map(time::iso),
            "error": if j.error.is_empty() { Value::Null } else { json!(j.error) },
            "inputLength": job::value(s, Part::Run, "inputLength"),
        }),
        None => Value::Null,
    };
    // where the removal of the agent stands, for readers of that part (fleet administrators)
    entry["wipe"] = match job::wipe(s) {
        Some(w) => json!({
            "requestedAt": w.requested_at,
            "waiting": w.waiting(t),
            "failed": w.failed.map(|f| json!({
                "failedAt": f.failed_at, "attempts": f.attempts, "message": f.message,
            })),
        }),
        None => Value::Null,
    };
}

pub fn overview(caller: &dyn Host, p: &Value) -> Result<Value, String> {
    let only = opt_str(p, "fleet")?;
    let t = now(caller)?;
    let module = caller
        .rooms()?
        .get(MODULE_ROOM)
        .and_then(Value::as_str)
        .map(String::from);
    let can_admin = match &module {
        Some(r) => holds(caller, r, ADMIN_RIGHT).unwrap_or(false),
        None => false,
    };
    let own = own_account(caller);
    let rights = std::cell::OnceCell::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut fleets = Vec::new();
    for f in query_all(caller, FLEET, json!({ "references": true, "limit": 100 }))? {
        let fid = id_of(&f);
        if only.is_some_and(|o| o != fid) {
            continue;
        }
        let mut agents = Vec::new();
        let mut overdue = false;
        for aid in refs(&f, "agents") {
            let Ok(a) = caller.get(&aid) else { continue };
            let text = |k: &str| {
                let v = attr_str(&a, AGENT, k);
                if v.is_empty() { Value::Null } else { json!(v) }
            };
            let mut entry = json!({
                "id": aid, "name": attr_str(&a, AGENT, "name"), "slot": attr_i64(&a, AGENT, "slot"),
                "profile": attr_str(&a, AGENT, "profile"), "state": attr_str(&a, AGENT, "state"),
                "account": first_ref(&a, "account"),
                "accountOrigin": text("accountOrigin"), "a2aAgent": text("a2aAgent"),
                "assigned": !attr_str(&a, AGENT, "accountAssignment").is_empty(),
                "accountActive": attr(&a, AGENT, "accountActive"),
                "enroll": text("enroll"), "enrollError": text("enrollError"),
                "codeWaiting": !attr_str(&a, AGENT, "sealedCode").is_empty(),
                "sponsorChanged": attr(&a, AGENT, "sponsorChanged"),
                // kept by the carrier, which reads the fleet's drone: the same for every caller
                "wakerStale": marked_stale(&a),
                "linkedByMe": attr_str(&a, AGENT, "linkedBy") == caller.me(),
                "task": task_of(&a),
            });
            // the state of an account the module made, for its sponsor (token expiry, use of
            // the code); never a code or a token. The sponsor does not read the account itself,
            // so the reference stays hidden from them: its id comes from the copy on the session.
            let account = first_ref(&a, "account").or_else(|| {
                first_ref(&a, "session")
                    .and_then(|sid| caller.get(&sid).ok())
                    .map(|s| attr_str(&s, SESSION, "accountId"))
                    .filter(|x| !x.is_empty())
            });
            if can_admin
                && let Some(acc) = account
                && let Ok(info) = caller.account_info(&acc)
            {
                entry["accountInfo"] = json!({
                    "active": info.get("active"), "tokens": info.get("tokens"),
                    "tokenExpires": info.get("tokenExpires"), "redeemedAt": info.get("redeemedAt"),
                    "attemptsAfterUse": info.get("attemptsAfterUse"), "lastUsed": info.get("lastUsed"),
                });
            }
            if let Some(sid) = first_ref(&a, "session")
                && let Ok(s) = caller.get(&sid)
            {
                seen.insert(sid.clone());
                session_entry(caller, own, &rights, &mut entry, &sid, &s, t);
                overdue |= job_overdue(&s, t);
            }
            // the session may keep the id of an account that was deleted while the agent is being
            // removed: the agent says so by saying nothing of it
            if attr_str(&a, AGENT, "state") == "removing" && entry["accountActive"].is_null() {
                entry["account"] = Value::Null;
                entry["registered"] = json!(false);
            }
            if entry["account"].is_null() {
                entry["accountActive"] = Value::Null;
            }
            agents.push(entry);
        }
        agents.sort_by_key(|a| a["slot"].as_i64().unwrap_or(0));
        fleets.push(json!({
            "id": fid, "name": attr_str(&f, FLEET, "name"), "state": attr_str(&f, FLEET, "state"),
            "maxAgents": attr_i64(&f, FLEET, "maxAgents"), "profiles": attr_list(&f, FLEET, "profiles"),
            "drone": first_ref(&f, "drone"), "sealKey": attr_str(&f, FLEET, "sealKey"),
            "droneVersion": attr_str(&f, FLEET, "droneVersion"), "startedAt": attr(&f, FLEET, "startedAt"),
            "droneSilentSince": attr(&f, FLEET, "droneSilentSince"),
            "task": task_of(&f),
            "scheduleErrors": Some(units::stored(&f)).filter(|m| !m.is_empty()),
            "scheduleOverdue": overdue,
            "agents": agents,
        }));
    }
    fleets.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    // sessions shared with the caller (pane profiles only) whose fleet it cannot see
    let mut shared = Vec::new();
    if only.is_none() {
        for s in query_all(caller, SESSION, json!({ "references": true, "limit": 100 }))? {
            let sid = id_of(&s);
            if seen.contains(&sid) {
                continue;
            }
            // the agent may not be readable: the session stands in for it
            let id = first_ref(&s, "agent").unwrap_or_else(|| sid.clone());
            let mut entry = json!({ "id": id, "name": attr_str(&s, SESSION, "agentName"), "account": first_ref(&s, "account") });
            session_entry(caller, own, &rights, &mut entry, &sid, &s, t);
            shared.push(entry);
        }
        shared.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    }
    let health = if can_admin {
        health(caller)
    } else {
        Value::Null
    };
    Ok(
        json!({ "fleets": fleets, "shared": shared, "canAdmin": can_admin && own.person, "health": health, "now": time::iso(t) }),
    )
}
