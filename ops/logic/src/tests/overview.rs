// SPDX-License-Identifier: Apache-2.0
//! `overview` reads agents and sessions as lists. The answer stays the one of version 0.8.1, which
//! read them one by one ([`crate::ops::overview_before`]), for every kind of caller; and the number of
//! questions to the kernel per agent has a limit.

use std::cell::RefCell;
use std::collections::BTreeMap;

use super::*;
use crate::ops::overview_before;

/// What someone else does once the list of a type has been read.
type Then<'a> = Box<dyn FnOnce() + 'a>;

/// A caller's handle that counts what is asked of the kernel, reads lists in pages of a chosen size,
/// leaves objects out of lists and lets somebody else in between two lists.
struct Watched<'a> {
    inner: Handle<'a>,
    page: Option<u64>,
    left_out: Vec<String>,
    after: RefCell<Option<(&'static str, Then<'a>)>>,
    calls: RefCell<BTreeMap<String, usize>>,
}

impl<'a> Watched<'a> {
    fn new(k: &'a Kernel, who: &str) -> Watched<'a> {
        Watched::new_at(&k.w, who.to_string())
    }

    fn new_at(w: &'a RefCell<crate::sim::World>, me: String) -> Watched<'a> {
        Watched {
            inner: Handle {
                w,
                me,
                read_only: true,
            },
            page: None,
            left_out: Vec::new(),
            after: RefCell::new(None),
            calls: RefCell::default(),
        }
    }

    fn count(&self, what: &str) {
        *self.calls.borrow_mut().entry(what.into()).or_default() += 1;
    }

    fn asked(&self, what: &str) -> usize {
        self.calls.borrow().get(what).copied().unwrap_or(0)
    }

    fn all(&self) -> usize {
        self.calls.borrow().values().sum()
    }
}

/// The operation, with a handle of the module's carrier beside the caller's.
fn overview(h: &Watched, p: &Value) -> Result<Value, String> {
    let mut sys = Watched::new_at(h.inner.w, h.inner.w.borrow().carrier.clone());
    sys.page = h.page;
    let r = crate::ops::overview(h, &sys, p);
    // for a fleet administrator alone, and never more than one list of agents and one of sessions beside
    // a look at each fleet; of one fleet no list at all
    let room = h.inner.w.borrow().flotte.clone();
    if !h
        .inner
        .may(&room, "create@flotte:AdminRight")
        .unwrap_or(false)
    {
        assert_eq!(sys.all(), 0, "{:?}", sys.calls);
    } else if h.page.is_none() {
        let fleets = h.inner.w.borrow().of_type("flotte:Fleet").len();
        let pages = h.asked("query flotte:Agent") + h.asked("query flotte:Session");
        let lists = sys.asked("query flotte:Agent") + sys.asked("query flotte:Session");
        assert!(lists <= pages, "{:?}", sys.calls);
        assert_eq!(sys.asked("query flotte:Fleet"), 0);
        if p.get("fleet").is_none() {
            assert!(sys.asked("get") <= fleets, "{:?}", sys.calls);
        } else {
            assert_eq!(lists, 0);
        }
    }
    r
}

impl Host for Watched<'_> {
    fn me(&self) -> String {
        self.inner.me()
    }
    fn get(&self, id: &str) -> Result<Value, String> {
        self.count("get");
        self.inner.get(id)
    }
    fn query(&self, t: &str, filter: &Value) -> Result<Value, String> {
        self.count(&format!("query {t}"));
        let mut f = filter.clone();
        if let Some(n) = self.page {
            f["limit"] = json!(n);
        }
        let mut r = self.inner.query(t, &f)?;
        if let Some(items) = r.get_mut("items").and_then(Value::as_array_mut) {
            items.retain(|o| !self.left_out.contains(&crate::id_of(o)));
        }
        let due = r["next"].is_null() && self.after.borrow().as_ref().is_some_and(|a| a.0 == t);
        if due {
            let (_, then) = self.after.borrow_mut().take().unwrap();
            then();
        }
        Ok(r)
    }
    fn ends(&self, _: &str, _: &str, _: u32, _: u32) -> Result<Vec<String>, String> {
        unreachable!("overview does not ask this")
    }
    fn order(&self, _: &Value) -> Result<Value, String> {
        unreachable!("overview writes nothing")
    }
    fn text(&self, _: &str, _: &str) -> Result<String, String> {
        unreachable!("overview does not ask this")
    }
    fn may(&self, id: &str, art: &str) -> Result<bool, String> {
        self.count("may");
        self.inner.may(id, art)
    }
    fn rooms(&self) -> Result<Value, String> {
        self.count("rooms");
        self.inner.rooms()
    }
    fn now_ms(&self) -> Result<i64, String> {
        self.count("now");
        self.inner.now_ms()
    }
    fn create_agent_account(&self, _: &str, _: &str) -> Result<String, String> {
        unreachable!("overview writes nothing")
    }
    fn issue_redeem_code(&self, _: &str, _: u32) -> Result<Value, String> {
        unreachable!("overview writes nothing")
    }
    fn revoke_tokens(&self, _: &str) -> Result<u32, String> {
        unreachable!("overview writes nothing")
    }
    fn deactivate_account(&self, _: &str) -> Result<(), String> {
        unreachable!("overview writes nothing")
    }
    fn account_info(&self, account: &str) -> Result<Value, String> {
        self.count("account_info");
        self.inner.account_info(account)
    }
    fn blockers(&self, _: &[String]) -> Result<Value, String> {
        unreachable!("overview deletes nothing")
    }
    fn generator(&self, request: &Value) -> Result<Value, String> {
        self.count("generator");
        self.inner.generator(request)
    }
    fn begin_transaction(&self, _: &Value) -> Result<Value, String> {
        unreachable!("overview writes nothing")
    }
    fn order_in(&self, _: &str, _: &Value) -> Result<Value, String> {
        unreachable!("overview writes nothing")
    }
    fn end_transaction(&self, _: &str, _: &Value) -> Result<Value, String> {
        unreachable!("overview writes nothing")
    }
    fn rollback_transaction(&self, _: &str) -> Result<Value, String> {
        unreachable!("overview writes nothing")
    }
    fn transaction_lock(&self, _: &str, _: &Value) -> Result<Value, String> {
        unreachable!("overview writes nothing")
    }
    fn transactions(&self, _: &Value) -> Result<Value, String> {
        unreachable!("overview does not ask this")
    }
}

fn call(t: &T, who: &str, op: &str, p: Value) -> Value {
    ok(t.k.call(who, op, p, Via::Request))
}

/// Agents in every state the overview tells apart, in two fleets with a drone and one without, and
/// the callers by what they are.
fn tenant() -> (T, Vec<(&'static str, String)>) {
    let t = T::new();
    t.start(&t.op, REF1);
    let mut who: Vec<(&'static str, String)> = Vec::new();
    let mut person = |name: &'static str, rights: &[(&str, &str)]| {
        let p = t.k.person(name);
        for (profile, room) in rights {
            t.k.assign(profile, &p, room);
        }
        who.push((name, p.clone()));
        p
    };
    let (room, at) = (t.agent_room(), t.fleet_room.clone());
    // shares the module made, by hand and left behind
    let writer = person("paneWriter", &[]);
    let viewer = person("paneViewer", &[]);
    for (to, mode) in [(&writer, "write"), (&viewer, "read")] {
        call(
            &t,
            &t.op,
            "sharePane",
            json!({ "agent": t.agent, "to": to, "mode": mode }),
        );
    }
    person("paneOwner by hand", &[("flotte:paneOwner", &room)]);
    let lost = person("holder of a right left behind", &[]);
    stray(&t, "flotte:paneWriter", &lost);
    person("stranger", &[]);
    person("viewer", &[("flotte:viewer", &at)]);
    person("operator of all fleets", &[("flotte:operator", "flotte")]);
    person("fleetOperator", &[("flotte:fleetOperator", &at)]);
    person(
        "viewer with a pane",
        &[("flotte:viewer", &at), ("flotte:paneOwner", &room)],
    );
    let admin2 = person(
        "administrator who reads no accounts",
        &[("flotte:fleetAdmin", "flotte")],
    );
    person("tenant administrator", &[("test:tenantAdmin", "root")]);
    person("reader of fleets", &[("test:fleetReader", "flotte")]);
    person(
        "reader of agents without sessions",
        &[("test:agentReader", "flotte")],
    );
    person(
        "reader of sessions without agents",
        &[("test:sessionReader", "flotte")],
    );
    person(
        "reader of assignments",
        &[
            ("flotte:viewer", &at),
            ("flotte:paneOwner", &room),
            ("test:assignmentReader", "root"),
        ],
    );
    // accounts of the module: registered; being removed with the account deleted, kept, and failed
    let (_, _, own, _) = made_agent(&t);
    let (gone, _, _, _) = made_agent_named(&t, "gone");
    let (kept, _, off, _) = made_agent_named(&t, "kept");
    call(&t, &t.admin, "removeAgent", json!({ "agent": gone }));
    t.wipe_fails(true);
    call(
        &t,
        &t.admin,
        "removeAgent",
        json!({ "agent": kept, "account": "keep" }),
    );
    // an account linked but not registered, one switched off, and one of another module
    second_agent(&t);
    let add = |fleet: &str, name: &str| {
        s(
            &call(
                &t,
                &t.admin,
                "addAgent",
                json!({ "fleet": fleet, "name": name, "profile": "shell" }),
            ),
            "agent",
        )
    };
    let ext = add(&t.fleet, "ext");
    let foreign = t.k.module_agent_account("ext", "otheragents", &t.admin);
    call(
        &t,
        &t.admin,
        "linkAccount",
        json!({ "agent": ext, "account": foreign }),
    );
    let beta = fleet_with_drone(&t, "beta", 20);
    let (far, waiting) = (add(&beta, "far"), add(&beta, "waiting"));
    // its account is made by an administrator who does not read it: known by the session's copy only
    call(&t, &admin2, "createAccount", json!({ "agent": waiting }));
    let disabled = t.k.agent_account("disabled");
    call(
        &t,
        &t.admin,
        "linkAccount",
        json!({ "agent": far, "account": disabled }),
    );
    t.k.switch_off(&disabled);
    let starter = person(
        "starter in the other fleet",
        &[("flotte:operator", "flotte")],
    );
    call(&t, &starter, "startSession", json!({ "agent": far }));
    call(&t, &t.admin, "createFleet", json!({ "name": "empty" }));
    // tasks, marks and overdue jobs
    t.k.advance(3 * 3_600_000);
    t.sync();
    who.extend([
        ("fleetAdmin and sponsor", t.admin.clone()),
        ("operator who started", t.op.clone()),
        ("drone", t.drone.clone()),
        ("the agent's own account", t.account.clone()),
        ("an account of the module", own),
        ("a kept account", off),
        ("an account of another module", foreign),
        ("carrier", t.k.w.borrow().carrier.clone()),
    ]);
    (t, who)
}

/// Both answers, the earlier one first, to a handle set the same way.
fn both(t: &T, who: &str, p: &Value, set: impl Fn(&mut Watched)) -> [Value; 2] {
    let mut h = Watched::new(&t.k, who);
    set(&mut h);
    [ok(overview_before::overview(&h, p)), ok(overview(&h, p))]
}

fn entries(ov: &Value) -> Vec<Value> {
    let fleets = ov["fleets"].as_array().unwrap().iter();
    fleets
        .flat_map(|f| f["agents"].as_array().unwrap())
        .chain(ov["shared"].as_array().unwrap())
        .cloned()
        .collect()
}

/// Every caller sees and is offered the same as before: whole, for one fleet, with lists of many
/// pages, and where a list lacks objects the caller reads.
#[test]
fn every_caller_gets_the_answer_as_before() {
    let (t, callers) = tenant();
    let of_type = |x: &str| t.k.w.borrow().of_type(x);
    let fleets = of_type("flotte:Fleet");
    // what the caller reads only by another part than the one of its type is in no list of that type
    let (agents, sessions) = (of_type("flotte:Agent"), of_type("flotte:Session"));
    let unlisted = [
        ("agents", agents.clone()),
        ("sessions", sessions.clone()),
        ("agents and sessions", [agents, sessions].concat()),
    ];
    let mut shown = BTreeMap::new();
    let mut fields: BTreeMap<&str, std::collections::BTreeSet<String>> = BTreeMap::new();
    for (name, who) in &callers {
        let [before, now] = both(&t, who, &json!({}), |_| ());
        assert_eq!(now, before, "{name}");
        for page in [1, 2, 3] {
            let [paged, now] = both(&t, who, &json!({}), |h| h.page = Some(page));
            assert_eq!([&paged, &now], [&before; 2], "{name}, {page} a page");
        }
        for fleet in &fleets {
            let [before, now] = both(&t, who, &json!({ "fleet": fleet }), |_| ());
            assert_eq!(now, before, "{name}, one fleet");
        }
        for (what, ids) in &unlisted {
            let [earlier, now] = both(&t, who, &json!({}), |h| h.left_out = ids.clone());
            assert_eq!(now, earlier, "{name}, {what} in no list");
            // sessions shown without their fleet come from the list alone, all others do not need it
            if *what == "agents" || before["shared"] == json!([]) {
                assert_eq!(now, before, "{name}, {what} in no list");
            } else {
                assert_eq!(now["shared"], json!([]), "{name}, {what} in no list");
                for part in ["fleets", "canAdmin", "health"] {
                    assert_eq!(now[part], before[part], "{name}, {what} in no list: {part}");
                }
            }
        }
        let list = entries(&before);
        for e in &list {
            for f in [
                "canStart",
                "canStop",
                "canShare",
                "canWrite",
                "canScreen",
                "registered",
                "accountActive",
                "state",
            ] {
                fields.entry(f).or_default().insert(e[f].to_string());
            }
        }
        shown.insert(
            *name,
            (list.len(), before["shared"].as_array().unwrap().len()),
        );
    }
    // the comparison is about something: who sees how many entries, and how many of them as shared
    for (name, n) in [
        ("fleetAdmin and sponsor", (8, 0)),
        ("tenant administrator", (8, 0)),
        ("viewer", (6, 0)),
        ("reader of agents without sessions", (8, 0)),
        ("reader of sessions without agents", (8, 8)),
        ("reader of fleets", (0, 0)),
        ("paneOwner by hand", (1, 1)),
        ("paneWriter", (1, 1)),
        ("paneViewer", (1, 1)),
        ("the agent's own account", (1, 1)),
        ("stranger", (0, 0)),
    ] {
        assert_eq!(shown[name], n, "{name}");
    }
    for f in ["canStart", "canStop", "canShare", "canWrite", "canScreen"] {
        // yes, no, and nothing at an agent whose session the caller does not read
        assert_eq!(fields[f].len(), 3, "{f} was offered and not: {fields:?}");
    }
    assert_eq!(fields["registered"].len(), 3, "{fields:?}");
    assert_eq!(fields["accountActive"].len(), 3, "{fields:?}");
}

/// With more agents than a page holds the answer is the one as before, and what is asked of the
/// kernel for one more agent is three questions about rights and at most two about its
/// account: its state for administrators, and for whoever does not read it whether they do. No agent,
/// session or snapshot is read alone.
#[test]
fn a_limited_number_of_calls_for_each_agent() {
    let t = T::new();
    let reader = t.k.person("reader");
    t.k.assign("flotte:operator", &reader, "flotte");
    let manager = t.k.person("manager");
    t.k.assign("flotte:fleetAdmin", &manager, "flotte");
    let mut n = 1;
    let mut last: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for part in ["a", "b", "c"] {
        for f in 0..2 {
            let fleet = fleet_with_drone(&t, &format!("{part}{f}"), 20);
            for i in 0..20 {
                let name = format!("{part}{f}-{i}");
                let r = call(
                    &t,
                    &t.admin,
                    "addAgent",
                    json!({ "fleet": fleet, "name": name, "profile": "shell" }),
                );
                let account = t.k.agent_account(&name);
                call(
                    &t,
                    &t.admin,
                    "linkAccount",
                    json!({ "agent": r["agent"], "account": account }),
                );
                n += 1;
            }
        }
        // how many questions about an account, and whether the caller reads accounts
        for (name, who, about, reads) in [
            ("administrator who reads accounts", &t.admin, 1, true),
            ("administrator who does not", &manager, 2, false),
            ("operator", &reader, 1, false),
        ] {
            let h = Watched::new(&t.k, who);
            let now = ok(overview(&h, &json!({})));
            assert_eq!(entries(&now).len(), n, "{name}");
            if part == "c" {
                assert!(n > 100, "more than a page");
                assert_eq!(h.asked("query flotte:Agent"), 2);
                assert_eq!(h.asked("query flotte:Session"), 2);
                let before = ok(overview_before::overview(
                    &Watched::new(&t.k, who),
                    &json!({}),
                ));
                assert_eq!(now, before, "{name}");
            }
            // the caller's own account; and for whoever reads no accounts each agent's, since only the
            // refusal tells that its registration is not theirs to know
            let single = if reads { 1 } else { n + 1 };
            assert!(h.asked("get") <= single, "{name}: {:?}", h.calls);
            assert!(h.asked("may") <= 3 * n + 1, "{name}: {:?}", h.calls);
            if let Some((m, calls)) = last.insert(name, (n, h.all())) {
                // and at most one more page of each list
                let each = (3 + about) * (n - m);
                let more = h.all() - calls;
                assert!((each..=each + 2).contains(&more), "{name}: {:?}", h.calls);
            }
        }
    }
}

/// Between two lists somebody removes an agent, or adds one: nothing fails, no agent is shown twice,
/// and one that is gone is not shown as shared.
#[test]
fn changes_between_the_lists() {
    for list in ["flotte:Fleet", "flotte:Agent"] {
        let t = T::new();
        let (agent, session, _) = second_agent(&t);
        call(&t, &t.admin, "removeAgent", json!({ "agent": agent }));
        let h = Watched::new(&t.k, &t.admin);
        let k = &t.k;
        let drone = t.drone.clone();
        *h.after.borrow_mut() = Some((list, Box::new(move || assert_eq!(wipe_all(k, &drone), 1))));
        let ov = ok(overview(&h, &json!({})));
        assert!(h.after.borrow().is_none(), "it came in between");
        assert!(!t.k.w.borrow().objs.contains_key(&session), "gone");
        assert_eq!(ov["shared"], json!([]), "after {list}");
        let mine: Vec<Value> = entries(&ov)
            .into_iter()
            .filter(|e| e["id"] == json!(agent))
            .collect();
        // read before it went, it is shown without a session; the next reading does not show it
        assert_eq!(mine.len(), usize::from(list == "flotte:Agent"), "{mine:?}");
        assert!(mine.iter().all(|e| e.get("session").is_none()), "{mine:?}");
        assert_eq!(
            entries(&ok(overview(&Watched::new(&t.k, &t.admin), &json!({})))).len(),
            1
        );
    }
    for list in ["flotte:Fleet", "flotte:Agent"] {
        let t = T::new();
        let h = Watched::new(&t.k, &t.admin);
        let tenant = &t;
        *h.after.borrow_mut() = Some((list, Box::new(move || drop(second_agent(tenant)))));
        let ov = ok(overview(&h, &json!({})));
        let mut ids: Vec<String> = entries(&ov).iter().map(|e| s(e, "id")).collect();
        let shown = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), shown, "none twice");
        assert_eq!(
            ov["fleets"][0]["agents"].as_array().unwrap().len(),
            1,
            "as the fleet was read"
        );
    }
}
