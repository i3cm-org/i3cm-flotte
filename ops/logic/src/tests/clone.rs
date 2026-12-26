// SPDX-License-Identifier: Apache-2.0
//! Cloning (kernel 0.13.0-beta.1). No object of the module is copied by anybody: a second one would name the
//! same account, and a copied snapshot or session would carry what only its readers may see. The types are
//! marked `@notClonable`, so the kernel refuses it. Should a mark ever be missing, `guard` does: the kernel
//! runs the module's hooks on `create` for every type a clone takes over.

use super::*;

const TASK: &str = "tasks:Task";

/// A tenant whose agent has a snapshot, an open input and the module's task, and the people who ask.
fn tenant() -> (T, Vec<String>) {
    let t = T::new();
    let admin = t.k.person("tenant-admin");
    t.k.assign("test:tenantAdmin", &admin, "root");
    let owner = t.k.person("pane-owner");
    for p in ["flotte:fleetAdmin", "flotte:paneOwner", "test:tenantAdmin"] {
        t.k.assign(p, &owner, "root");
    }
    let mut w = t.k.w.borrow_mut();
    let task = json!({ "subject": "removed?", "status": "open", "role": "flotte:wipe" });
    let o = w.objs.get_mut(&t.agent).unwrap();
    if !o.carries(TASK) {
        o.types.push(TASK.into());
        o.parts
            .insert(TASK.into(), task.as_object().cloned().unwrap());
    }
    drop(w);
    (t, vec![admin, owner])
}

fn screen_of(t: &T) -> String {
    t.k.w.borrow().targets(&t.session, "screen")[0].clone()
}

/// The order as it is, and in a transaction: both answers.
fn both(t: &T, who: &str, ops: &Value) -> [Result<Value, String>; 2] {
    let direct = t.k.order(who, ops);
    let tx = s(&ok(t.k.begin_transaction(who, &json!({}))), "id");
    let within = t.k.order(who, &json!({ "transaction": tx, "ops": ops }));
    [direct, within]
}

fn clone_of(t: &T, id: &str) -> Value {
    let root = t.k.w.borrow().root.clone();
    json!([{ "op": "clone", "id": id, "ref": "c", "room": root }])
}

#[test]
fn nobody_clones_an_object_of_the_module() {
    let (t, people) = tenant();
    let before = t.k.dump();
    for (marked, refusal) in [(true, "object.no_clone"), (false, "flotte.managed")] {
        t.k.w.borrow_mut().clonable = !marked;
        for who in &people {
            for id in [&t.fleet, &t.agent, &t.session, &screen_of(&t)] {
                for r in both(&t, who, &clone_of(&t, id)) {
                    assert_eq!(eid(r), refusal, "{id}");
                }
            }
        }
    }
    assert_eq!(t.k.dump()["objects"], before["objects"]);
}

/// The types that objects of the module are of, and the markers, are marked; the simulator knows them.
#[test]
fn the_types_are_marked() {
    let ts = include_str!("../../../../i3cm/types/flotte.ts");
    let mut marked: Vec<String> = ts
        .lines()
        .zip(ts.lines().skip(1))
        .filter(|(marks, _)| marks.starts_with("@ns(") && marks.contains(" @notClonable"))
        .filter_map(|(_, class)| class.strip_prefix("export class ")?.split(' ').next())
        .map(|name| format!("flotte:{name}"))
        .collect();
    let mut known = crate::sim::NOT_CLONABLE.to_vec();
    known.sort();
    marked.sort();
    assert_eq!(marked, known);
}

/// A task of somebody else with the module's agent below it: the clone of the whole leaves the agent
/// out. Without the mark `guard` refuses it with the agent.
#[test]
fn an_agent_is_not_cloned_as_a_part_of_another_whole() {
    let (t, people) = tenant();
    let whole = {
        let mut w = t.k.w.borrow_mut();
        let root = w.root.clone();
        w.add(
            TASK,
            json!({ "subject": "theirs", "status": "open" }),
            &[&root],
        )
    };
    // alone it is cloned: what is refused below is the agent
    ok(t.k.order(&people[0], &clone_of(&t, &whole)));
    t.k.w
        .borrow_mut()
        .link("tasks:Task.parent", &t.agent, &whole);
    let agents = || {
        let w = t.k.w.borrow();
        w.objs
            .values()
            .filter(|o| o.carries("flotte:Agent"))
            .count()
    };
    let n = agents();
    for r in both(&t, &people[0], &clone_of(&t, &whole)) {
        ok(r);
    }
    assert_eq!(agents(), n);
    t.k.w.borrow_mut().clonable = true;
    let before = t.k.dump();
    for r in both(&t, &people[0], &clone_of(&t, &whole)) {
        assert_eq!(eid(r), "flotte.managed");
    }
    assert_eq!(t.k.dump()["objects"], before["objects"]);
}

/// Accounts are cloned by nobody, so no clone is a second holder of what an account may do.
#[test]
fn an_account_is_not_cloned() {
    let (t, people) = tenant();
    for r in both(&t, &people[0], &clone_of(&t, &t.account)) {
        assert_eq!(eid(r), "object.no_clone");
    }
}
