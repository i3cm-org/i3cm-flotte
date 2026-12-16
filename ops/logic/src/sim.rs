//! A small stand-in for a tenant of the kernel, for the unit tests and for the kernel mock of the
//! integration tests: objects in rooms with versions and texts, links, profiles assigned at
//! rooms, the module's carrier, filter events, an audit trail, a clock that tests can move, and
//! the kernel's side of the pane routes (`GET /v1/agents/{account}/pane`,
//! `POST /v1/agents/{account}/pane/keys`) with `directOnly`, `humanOnly` and the rule that the
//! pane operations run only from those routes (`operation.pane_only`).
//!
//! It knows only what the module uses, and decides rights the way the kernel's rules describe
//! them: a right of a profile assigned at room R covers what lies in R or below; `write`
//! includes `read`. What is not modelled (groups, blocks, `profileRooms`, parts) is not used by
//! the module.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::{Host, OpDef, dispatch, error, op_def};

/// The kernel's rule for one profile: which arts on which types (rights act at the room of the
/// assignment and below).
pub fn profile_rights(name: &str) -> Vec<(&'static [&'static str], &'static [&'static str])> {
    const R: &[&str] = &["read"];
    const RW: &[&str] = &["read", "write"];
    const C: &[&str] = &["create"];
    match name {
        "flotte:viewer" => vec![(R, &["flotte:Fleet", "flotte:Agent", "flotte:Session"])],
        "flotte:operator" => vec![
            (R, &["flotte:Fleet", "flotte:Agent", "flotte:Session"]),
            (C, &["flotte:StartRight"]),
        ],
        "flotte:fleetAdmin" => vec![
            (R, &["flotte:Fleet", "flotte:Agent", "flotte:Session"]),
            (C, &["flotte:AdminRight"]),
        ],
        "flotte:paneViewer" => vec![(R, &["flotte:Session", "flotte:Screen"])],
        "flotte:paneWriter" => vec![
            (R, &["flotte:Screen", "flotte:Job"]),
            (RW, &["flotte:Session"]),
        ],
        "flotte:paneOwner" => vec![
            (R, &["flotte:Screen", "flotte:Job"]),
            (RW, &["flotte:Session"]),
            (C, &["flotte:ShareRight"]),
        ],
        "flotte:drone" => vec![
            (
                R,
                &[
                    "flotte:Fleet",
                    "flotte:Agent",
                    "flotte:Session",
                    "flotte:Screen",
                    "flotte:Job",
                ],
            ),
            (C, &["flotte:DroneRight"]),
        ],
        // not of the module: lets a test account read accounts (as a tenant administrator would)
        "test:accountReader" => vec![(
            R,
            &[
                "base:PersonAccount",
                "base:AgentAccount",
                "base:DroneAccount",
            ],
        )],
        _ => vec![],
    }
}

pub const PROFILES: &[&str] = &[
    "flotte:viewer",
    "flotte:operator",
    "flotte:fleetAdmin",
    "flotte:paneViewer",
    "flotte:paneWriter",
    "flotte:paneOwner",
    "flotte:drone",
    "test:accountReader",
];

/// Named filters of the module, as `i3cm/module.ts` declares them.
pub const FILTERS: &[(&str, &str, &str)] = &[
    ("flotte:jobs", "flotte:Job", "state = 'open'"),
    (
        "flotte:attention",
        "flotte:Session",
        "state in ('trust_prompt', 'auth_prompt')",
    ),
];

/// Characters an input through the pane route may have at most.
pub const PANE_KEYS_LIMIT: usize = 1024;

#[derive(Clone, Debug, Default)]
pub struct Obj {
    pub types: Vec<String>,
    pub attrs: Map<String, Value>,
    pub rooms: Vec<String>,
    pub version: u64,
    pub texts: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Link {
    pub reference: String,
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub seq: u64,
    pub kind: &'static str,
    pub id: String,
    pub filter: String,
    /// the rooms the object lay in, for the read check of a deleted object
    pub rooms: Vec<String>,
    pub t: String,
}

#[derive(Clone, Debug, Default)]
pub struct World {
    pub objs: BTreeMap<String, Obj>,
    pub links: Vec<Link>,
    pub next: u64,
    pub root: String,
    pub flotte: String,
    pub carrier: String,
    pub clock: i64,
    pub events: Vec<Event>,
    pub seq: u64,
    /// cursors below this number are gone (`events.gone`)
    pub oldest: u64,
    pub audit: Vec<Value>,
    /// last `showpane` audit line per caller and agent account
    pub show_audit: BTreeMap<(String, String), i64>,
    /// objects written in the open order
    touched: BTreeSet<String>,
    /// filter membership of touched objects when the order first touched them
    before: BTreeMap<String, (Vec<String>, Vec<String>)>,
    local: BTreeMap<String, String>,
}

pub fn err(id: &str, status: u16) -> String {
    json!({ "error_id": id, "description": id, "status": status }).to_string()
}

/// The opposite end of a reference, seen from its target.
fn reverse(reference: &str) -> &'static str {
    match reference {
        "flotte:Agent.fleet" => "agents",
        "flotte:Fleet.drone" => "flotteFleet",
        "flotte:Agent.account" => "flotteAgent",
        "flotte:Session.agent" => "session",
        "flotte:Session.account" => "flotteSession",
        "flotte:Session.startedBy" => "flotteStarted",
        "flotte:Screen.session" => "screen",
        "flotte:Job.session" => "jobs",
        "flotte:Job.requestedBy" => "flotteRequested",
        "base:Assignment.profile" => "assignments",
        "base:Assignment.holder" => "assignments",
        other => panic!("unknown reference {other}"),
    }
}

fn forward(reference: &str) -> &str {
    reference.rsplit('.').next().unwrap_or(reference)
}

/// A tiny evaluator for the filter expressions the module uses: `a = 'v'`, `a in ('v', 'w')`,
/// joined by `and`.
pub fn matches(o: &Obj, expr: &str) -> bool {
    let expr = expr.trim();
    if expr.is_empty() {
        return true;
    }
    expr.split(" and ").all(|clause| {
        let c = clause.trim();
        let val = |s: &str| s.trim().trim_matches('\'').to_string();
        if let Some((a, v)) = c.split_once(" = ") {
            return o.attrs.get(a.trim()).and_then(Value::as_str) == Some(val(v).as_str());
        }
        if let Some((a, vs)) = c.split_once(" in ") {
            let list: Vec<String> = vs
                .trim()
                .trim_start_matches('(')
                .trim_end_matches(')')
                .split(',')
                .map(val)
                .collect();
            return o
                .attrs
                .get(a.trim())
                .and_then(Value::as_str)
                .is_some_and(|x| list.iter().any(|v| v == x));
        }
        panic!("filter not simulated: {c}")
    })
}

impl World {
    pub fn new() -> World {
        let mut w = World {
            clock: 1_796_342_400_000,
            ..World::default()
        }; // 2026-12-04T00:00:00Z
        w.root = w.add("base:Room", json!({ "name": "root" }), &[]);
        let root = w.root.clone();
        w.flotte = w.add("base:Room", json!({ "name": "flotte" }), &[&root]);
        w.carrier = w.add(
            "base:AgentAccount",
            json!({ "login": "flotte:system" }),
            &[&root],
        );
        for p in PROFILES {
            w.add("base:Profile", json!({ "name": p }), &[&root]);
        }
        w
    }

    pub fn id(&mut self) -> String {
        self.next += 1;
        format!("{:08x}-0000-4000-8000-{:012x}", self.next, self.next)
    }

    pub fn add(&mut self, t: &str, attrs: Value, rooms: &[&str]) -> String {
        let id = self.id();
        self.objs.insert(
            id.clone(),
            Obj {
                types: vec![t.to_string()],
                attrs: attrs.as_object().cloned().unwrap_or_default(),
                rooms: rooms.iter().map(|r| r.to_string()).collect(),
                version: 1,
                texts: BTreeMap::new(),
            },
        );
        id
    }

    pub fn link(&mut self, reference: &str, from: &str, to: &str) {
        reverse(reference);
        self.links.push(Link {
            reference: reference.into(),
            from: from.into(),
            to: to.into(),
        });
    }

    pub fn profile(&self, name: &str) -> String {
        self.objs
            .iter()
            .find(|(_, o)| o.types[0] == "base:Profile" && o.attrs["name"] == name)
            .map(|(id, _)| id.clone())
            .unwrap_or_else(|| panic!("no profile {name}"))
    }

    pub fn is(&self, id: &str, t: &str) -> bool {
        self.objs
            .get(id)
            .is_some_and(|o| o.types.iter().any(|x| x == t))
    }

    pub fn targets(&self, id: &str, end: &str) -> Vec<String> {
        let mut out = Vec::new();
        for l in &self.links {
            if l.from == id && forward(&l.reference) == end {
                out.push(l.to.clone());
            }
            if l.to == id && reverse(&l.reference) == end {
                out.push(l.from.clone());
            }
        }
        out
    }

    /// The room and every room above it.
    pub fn up(&self, room: &str) -> Vec<String> {
        let mut out = vec![room.to_string()];
        let mut r = room.to_string();
        while let Some(p) = self.objs.get(&r).and_then(|o| o.rooms.first().cloned()) {
            if out.contains(&p) {
                break;
            }
            out.push(p.clone());
            r = p;
        }
        out
    }

    /// Assignments held by an account: (profile name, room).
    pub fn assignments(&self, account: &str) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        for a in self.targets(account, "assignments") {
            if !self.is(&a, "base:Assignment")
                || !self.targets(&a, "holder").contains(&account.to_string())
            {
                continue;
            }
            let Some(p) = self.targets(&a, "profile").first().cloned() else {
                continue;
            };
            let name = self.objs[&p].attrs["name"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let room = self.objs[&a].rooms.first().cloned().unwrap_or_default();
            out.push((a, name, room));
        }
        out
    }

    pub fn holds_at(&self, account: &str, profile: &str, room: &str) -> bool {
        self.assignments(account)
            .iter()
            .any(|(_, p, r)| p == profile && r == room)
    }

    /// Whether `account` has `art` on type `t` at a room in `places` (or above).
    fn right(&self, account: &str, art: &str, t: &str, places: &[String]) -> bool {
        let ups: Vec<String> = places.iter().flat_map(|r| self.up(r)).collect();
        self.assignments(account).iter().any(|(_, p, room)| {
            ups.contains(room)
                && profile_rights(p).iter().any(|(arts, types)| {
                    (arts.contains(&art) || (art == "read" && arts.contains(&"write")))
                        && types.contains(&t)
                })
        })
    }

    pub fn reads(&self, account: &str, id: &str) -> bool {
        if account == self.carrier {
            return self.objs.contains_key(id);
        }
        let Some(o) = self.objs.get(id) else {
            return false;
        };
        let t = o.types[0].as_str();
        if t.ends_with("Account") {
            return id == account || self.right(account, "read", t, &o.rooms);
        }
        if t.starts_with("base:") {
            return false;
        }
        self.right(account, "read", t, &o.rooms)
    }

    pub fn may(&self, account: &str, id: &str, art: &str) -> bool {
        let Some(o) = self.objs.get(id) else {
            return false;
        };
        if let Some(t) = art.strip_prefix("create@") {
            let places = if o.types[0] == "base:Room" {
                vec![id.to_string()]
            } else {
                o.rooms.clone()
            };
            if account == self.carrier {
                return t.starts_with("flotte:") || t == "base:Room";
            }
            return self.right(account, "create", t, &places);
        }
        if account == self.carrier {
            return true;
        }
        match art {
            "read" => self.reads(account, id),
            "write" => self.right(account, "write", &o.types[0], &o.rooms),
            _ => false,
        }
    }

    pub fn view(&self, account: &str, id: &str) -> Option<Value> {
        if !self.reads(account, id) {
            return None;
        }
        let o = &self.objs[id];
        let mut references = Map::new();
        for l in &self.links {
            let (end, other) = if l.from == id {
                (forward(&l.reference).to_string(), &l.to)
            } else if l.to == id {
                (reverse(&l.reference).to_string(), &l.from)
            } else {
                continue;
            };
            if self.reads(account, other) || other == account {
                references
                    .entry(end)
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .unwrap()
                    .push(json!(other));
            }
        }
        Some(json!({
            "id": id,
            "_version": o.version,
            "types": o.types.iter().map(|t| json!({ "type": t })).collect::<Vec<_>>(),
            "parts": o.types.iter().map(|t| json!({ "type": t, "attributes": o.attrs })).collect::<Vec<_>>(),
            "references": references,
            "rooms": o.rooms,
        }))
    }

    fn membership(&self, id: &str) -> Vec<String> {
        let Some(o) = self.objs.get(id) else {
            return Vec::new();
        };
        FILTERS
            .iter()
            .filter(|(_, t, w)| o.types[0] == *t && matches(o, w))
            .map(|(n, _, _)| n.to_string())
            .collect()
    }

    fn touch(&mut self, id: &str) {
        if self.touched.insert(id.to_string()) {
            let rooms = self
                .objs
                .get(id)
                .map(|o| o.rooms.clone())
                .unwrap_or_default();
            self.before
                .insert(id.to_string(), (self.membership(id), rooms));
        }
    }

    fn resolve(&self, r: &str) -> String {
        if let Some(id) = self.local.get(r) {
            return id.clone();
        }
        if r == "flotte" {
            return self.flotte.clone();
        }
        r.to_string()
    }

    /// Applies order operations as `account` (only the carrier writes the module's objects).
    pub fn apply(&mut self, account: &str, ops: &Value) -> Result<Value, String> {
        let (list, expect) = match ops {
            Value::Array(a) => (a.clone(), Map::new()),
            Value::Object(o) => (
                o.get("ops")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
                o.get("expectVersions")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default(),
            ),
            _ => return Err(err("order.bad", 400)),
        };
        for (id, v) in &expect {
            let cur = self.objs.get(id).map(|o| o.version);
            if cur != v.as_u64() {
                return Err(err("version.changed", 409));
            }
        }
        let mut created = Map::new();
        for op in &list {
            let s = |k: &str| {
                op.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let kind = s("op");
            // the module's guard: only its carrier writes its objects
            let target_type = match kind.as_str() {
                "create" => op["types"]
                    .as_object()
                    .and_then(|t| t.keys().next().cloned())
                    .unwrap_or_default(),
                "link" => s("reference"),
                _ => self
                    .objs
                    .get(&self.resolve(&s("id")))
                    .map(|o| o.types[0].clone())
                    .unwrap_or_default(),
            };
            if target_type.starts_with("flotte:") && account != self.carrier {
                return Err(error(
                    "flotte.managed",
                    422,
                    "objects of the flotte module are written only by its operations",
                    "Use the module's operations.",
                    json!({}),
                ));
            }
            if (target_type.starts_with("base:") || target_type.is_empty())
                && account != self.carrier
            {
                return Err(err("rights.denied", 404));
            }
            match kind.as_str() {
                "create" => {
                    let room = self.resolve(&s("room"));
                    if !self.is(&room, "base:Room") {
                        return Err(err("room.unknown", 404));
                    }
                    let (t, attrs) = op["types"]
                        .as_object()
                        .and_then(|m| m.iter().next())
                        .map(|(t, a)| (t.clone(), a.clone()))
                        .ok_or_else(|| err("order.bad", 400))?;
                    if crate::MARKERS.contains(&t.as_str()) {
                        return Err(error(
                            "flotte.managed",
                            422,
                            "marker types have no objects",
                            "",
                            json!({}),
                        ));
                    }
                    if t == "flotte:Fleet" {
                        let name = attrs.get("name").cloned();
                        if self
                            .objs
                            .values()
                            .any(|o| o.types[0] == t && o.attrs.get("name") == name.as_ref())
                        {
                            return Err(err("integrity.not_unique", 409));
                        }
                    }
                    let mut a = attrs.as_object().cloned().unwrap_or_default();
                    a.retain(|_, v| !v.is_null());
                    let id = self.add(&t, Value::Object(a), &[&room]);
                    self.touched.insert(id.clone());
                    self.before.insert(id.clone(), (Vec::new(), vec![room]));
                    if let Some(r) = op.get("ref").and_then(Value::as_str) {
                        if self.local.contains_key(r) {
                            return Err(err("order.duplicate_ref", 400));
                        }
                        self.local.insert(r.into(), id.clone());
                        created.insert(r.into(), json!(id));
                    }
                }
                "update" => {
                    let id = self.resolve(&s("id"));
                    if !self.objs.contains_key(&id) {
                        return Err(err("object.not_found", 404));
                    }
                    self.touch(&id);
                    let o = self.objs.get_mut(&id).unwrap();
                    for (_, attrs) in op["types"].as_object().cloned().unwrap_or_default() {
                        for (k, v) in attrs.as_object().cloned().unwrap_or_default() {
                            if v.is_null() {
                                o.attrs.remove(&k);
                            } else {
                                o.attrs.insert(k, v);
                            }
                        }
                    }
                }
                "text" => {
                    let id = self.resolve(&s("id"));
                    if !self.objs.contains_key(&id) {
                        return Err(err("object.not_found", 404));
                    }
                    self.touch(&id);
                    self.objs
                        .get_mut(&id)
                        .unwrap()
                        .texts
                        .insert(s("textType"), s("content"));
                }
                "link" => {
                    let from = self.resolve(&s("from"));
                    let to = self.resolve(&s("to"));
                    if !self.objs.contains_key(&from) || !self.objs.contains_key(&to) {
                        return Err(err("object.not_found", 404));
                    }
                    self.touch(&from);
                    let reference = s("reference");
                    self.link(&reference, &from, &to);
                }
                "unlink" => {
                    let id = self.resolve(&s("id"));
                    let end = s("end");
                    self.touch(&id);
                    self.links
                        .retain(|l| !(l.from == id && forward(&l.reference) == end));
                }
                "delete" => {
                    let id = self.resolve(&s("id"));
                    if !self.objs.contains_key(&id) {
                        return Err(err("object.not_found", 404));
                    }
                    self.touch(&id);
                    self.objs.remove(&id);
                    self.links.retain(|l| l.from != id && l.to != id);
                }
                other => return Err(err(&format!("order.unknown_op.{other}"), 400)),
            }
        }
        Ok(Value::Object(created))
    }

    /// The end of an order: one new version per written object, filter events, local names end.
    pub fn commit(&mut self) {
        self.local.clear();
        let t = crate::time::iso(self.clock);
        for id in std::mem::take(&mut self.touched) {
            let (was, rooms) = self.before.remove(&id).unwrap_or_default();
            let now: Vec<String> = self.membership(&id);
            let rooms = self.objs.get(&id).map(|o| o.rooms.clone()).unwrap_or(rooms);
            if let Some(o) = self.objs.get_mut(&id) {
                o.version += 1;
            }
            for (f, _, _) in FILTERS {
                let (a, b) = (was.iter().any(|x| x == f), now.iter().any(|x| x == f));
                if a != b {
                    self.seq += 7; // numbers grow, not contiguous
                    self.events.push(Event {
                        seq: self.seq,
                        kind: if b { "enter" } else { "leave" },
                        id: id.clone(),
                        filter: f.to_string(),
                        rooms: rooms.clone(),
                        t: t.clone(),
                    });
                }
            }
        }
        self.before.clear();
    }

    pub fn of_type(&self, t: &str) -> Vec<String> {
        self.objs
            .iter()
            .filter(|(_, o)| o.types[0] == t)
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn attr(&self, id: &str, a: &str) -> Value {
        self.objs
            .get(id)
            .and_then(|o| o.attrs.get(a).cloned())
            .unwrap_or(Value::Null)
    }
}

/// A handle on the world as one account.
pub struct Handle<'a> {
    pub w: &'a RefCell<World>,
    pub me: String,
    /// a data source: every write is refused
    pub read_only: bool,
}

impl Host for Handle<'_> {
    fn me(&self) -> String {
        self.me.clone()
    }
    fn get(&self, id: &str) -> Result<Value, String> {
        self.w
            .borrow()
            .view(&self.me, id)
            .ok_or_else(|| err("object.not_found", 404))
    }
    fn query(&self, t: &str, filter: &Value) -> Result<Value, String> {
        let w = self.w.borrow();
        let sub = |o: &Obj| {
            o.types[0] == t || (t == "base:AgentAccount" && o.types[0] == "base:DroneAccount")
        };
        if let Some(eq) = filter.get("equals").and_then(Value::as_object) {
            let items: Vec<Value> = w
                .objs
                .iter()
                .filter(|(id, o)| sub(o) && (w.reads(&self.me, id) || o.types[0] == "base:Profile"))
                .filter(|(_, o)| eq.iter().all(|(k, v)| o.attrs.get(k) == Some(v)))
                .map(|(id, o)| w.view(&self.me, id).unwrap_or_else(|| json!({ "id": id, "parts": [{ "type": o.types[0], "attributes": o.attrs }] })))
                .collect();
            return Ok(json!(items));
        }
        let wh = filter.get("where").and_then(Value::as_str).unwrap_or("");
        let wh = FILTERS
            .iter()
            .find(|(n, _, _)| wh == format!("@{n}"))
            .map(|(_, _, w)| *w)
            .unwrap_or(wh);
        let after = filter
            .get("after")
            .and_then(Value::as_str)
            .map(String::from);
        let limit = filter
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .clamp(1, 500) as usize;
        let all: Vec<String> = w
            .objs
            .iter()
            .filter(|(id, o)| sub(o) && w.reads(&self.me, id))
            .filter(|(id, _)| after.as_ref().is_none_or(|a| id.as_str() > a.as_str()))
            .filter(|(_, o)| matches(o, wh))
            .map(|(id, _)| id.clone())
            .collect();
        let page: Vec<Value> = all
            .iter()
            .take(limit)
            .filter_map(|id| w.view(&self.me, id))
            .collect();
        let next = (all.len() > limit).then(|| all[limit - 1].clone());
        Ok(json!({ "items": page, "next": next }))
    }
    fn ends(&self, id: &str, end: &str, offset: u32, limit: u32) -> Result<Vec<String>, String> {
        let w = self.w.borrow();
        if !w.reads(&self.me, id) {
            return Err(err("object.not_found", 404));
        }
        Ok(w.targets(id, end)
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
            .filter(|x| w.reads(&self.me, x))
            .collect())
    }
    fn order(&self, ops: &Value) -> Result<Value, String> {
        if self.read_only {
            return Err(err("module.read_only", 400));
        }
        self.w.borrow_mut().apply(&self.me, ops)
    }
    fn text(&self, id: &str, text_type: &str) -> Result<String, String> {
        let w = self.w.borrow();
        if !w.reads(&self.me, id) {
            return Err(err("object.not_found", 404));
        }
        w.objs[id]
            .texts
            .get(text_type)
            .cloned()
            .ok_or_else(|| err("text.not_found", 404))
    }
    fn may(&self, id: &str, art: &str) -> Result<bool, String> {
        Ok(self.w.borrow().may(&self.me, id, art))
    }
    fn rooms(&self) -> Result<Value, String> {
        Ok(json!({ "flotte": self.w.borrow().flotte }))
    }
    fn now_ms(&self) -> Result<i64, String> {
        Ok(self.w.borrow().clock)
    }
}

/// The kernel around the world: operations with their flags, the pane routes, the schedule,
/// direct writes through the object API, and filter events.
#[derive(Default)]
pub struct Kernel {
    pub w: RefCell<World>,
}

/// How an operation is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// a request of the account itself (`POST /v1/modules/flotte/ops/{op}`)
    Request,
    /// the kernel's pane routes (`GET /v1/agents/{account}/pane`, `POST …/pane/keys`)
    Pane,
    /// `call` from module code, a hook or a schedule
    Call,
}

impl Kernel {
    pub fn new() -> Kernel {
        Kernel {
            w: RefCell::new(World::new()),
        }
    }

    pub fn now(&self) -> i64 {
        self.w.borrow().clock
    }

    pub fn advance(&self, ms: i64) {
        self.w.borrow_mut().clock += ms;
    }

    fn account(&self, t: &str, login: &str) -> String {
        let mut w = self.w.borrow_mut();
        let root = w.root.clone();
        w.add(t, json!({ "login": login }), &[&root])
    }

    pub fn person(&self, login: &str) -> String {
        self.account("base:PersonAccount", login)
    }
    pub fn agent_account(&self, login: &str) -> String {
        self.account("base:AgentAccount", login)
    }
    pub fn drone_account(&self, login: &str) -> String {
        self.account("base:DroneAccount", login)
    }

    /// Assigns a profile at a room, as a tenant administrator would (`root`, `flotte` or an id).
    pub fn assign(&self, profile: &str, holder: &str, room: &str) -> String {
        let mut w = self.w.borrow_mut();
        let room = match room {
            "root" => w.root.clone(),
            "flotte" => w.flotte.clone(),
            r => r.to_string(),
        };
        let p = w.profile(profile);
        let a = w.add(
            "base:Assignment",
            json!({ "profileRooms": false }),
            &[&room],
        );
        w.link("base:Assignment.profile", &a, &p);
        w.link("base:Assignment.holder", &a, holder);
        a
    }

    pub fn is_person(&self, account: &str) -> bool {
        self.w.borrow().is(account, "base:PersonAccount")
    }

    fn run(&self, caller: &str, def: &OpDef, params: &Value) -> Result<Value, String> {
        let saved = self.w.borrow().clone();
        let carrier = self.w.borrow().carrier.clone();
        let c = Handle {
            w: &self.w,
            me: caller.to_string(),
            read_only: def.data_source,
        };
        let s = Handle {
            w: &self.w,
            me: carrier,
            read_only: def.data_source,
        };
        let r = dispatch(
            def.name,
            &c,
            if def.impersonates { Some(&s) } else { None },
            params,
        );
        match &r {
            Ok(_) => self.w.borrow_mut().commit(),
            Err(_) => *self.w.borrow_mut() = saved,
        }
        r
    }

    /// Runs an operation as `caller`, with the kernel's checks of its flags.
    pub fn call(&self, caller: &str, op: &str, params: Value, via: Via) -> Result<Value, String> {
        let def = op_def(op).ok_or_else(|| err("module.unknown_operation", 404))?;
        if def.hook_only {
            return Err(err("module.hook_only", 400));
        }
        if def.direct_only && via == Via::Call {
            return Err(err("operation.direct_only", 409));
        }
        // the pane operations run only from the pane routes, and only they run from there
        if crate::PANE_OPS.contains(&op) != (via == Via::Pane) {
            return Err(err("operation.pane_only", 409));
        }
        if def.human_only && !self.is_person(caller) {
            return Err(err("operation.human_only", 409));
        }
        self.run(caller, def, &params)
    }

    /// The minutely schedule, as the module's carrier.
    pub fn schedule(&self) -> Result<Value, String> {
        let carrier = self.w.borrow().carrier.clone();
        self.run(
            &carrier,
            op_def("tick").unwrap(),
            &json!({ "scheduled": crate::time::iso(self.now()) }),
        )
    }

    /// The session that names this agent account, as the kernel finds it (`pane.type`).
    fn pane_session(&self, account: &str) -> Option<String> {
        let w = self.w.borrow();
        w.targets(account, "flotteSession")
            .into_iter()
            .find(|s| w.is(s, "flotte:Session"))
    }

    /// `GET /v1/agents/{account}/pane`.
    pub fn pane_show(&self, caller: &str, account: &str) -> Result<Value, String> {
        let session = self
            .pane_session(account)
            .filter(|s| self.w.borrow().reads(caller, s))
            .ok_or_else(|| err("pane.no_provider", 404))?;
        {
            let mut w = self.w.borrow_mut();
            let key = (caller.to_string(), account.to_string());
            let now = w.clock;
            if w.show_audit
                .get(&key)
                .is_none_or(|last| now - last >= 60_000)
            {
                w.show_audit.insert(key, now);
                let line = json!({ "at": crate::time::iso(now), "action": "pane.show", "account": caller, "agent": account });
                w.audit.push(line);
            }
        }
        self.call(
            caller,
            "showPane",
            json!({ "agent": account, "object": session }),
            Via::Pane,
        )
    }

    /// `POST /v1/agents/{account}/pane/keys`.
    pub fn pane_keys(&self, caller: &str, account: &str, body: &Value) -> Result<Value, String> {
        let session = self
            .pane_session(account)
            .filter(|s| self.w.borrow().reads(caller, s))
            .ok_or_else(|| err("pane.no_provider", 404))?;
        let keys = body
            .get("keys")
            .and_then(Value::as_str)
            .ok_or_else(|| err("pane.bad_request", 400))?;
        let length = keys.chars().count();
        if length > PANE_KEYS_LIMIT {
            return Err(json!({ "error_id": "pane.keys_too_long", "description": "pane.keys_too_long", "status": 400, "params": { "max": PANE_KEYS_LIMIT, "length": length } }).to_string());
        }
        if !self.w.borrow().may(caller, &session, "write") {
            return Err(err("rights.denied", 404));
        }
        let enter = body.get("enter").and_then(Value::as_bool).unwrap_or(false);
        let r = self.call(
            caller,
            "sendKeys",
            json!({ "agent": account, "object": session, "keys": keys, "enter": enter }),
            Via::Pane,
        )?;
        // in the operation's own order: an input that fails leaves no line
        let mut w = self.w.borrow_mut();
        let line = json!({ "at": crate::time::iso(w.clock), "action": "pane.keys", "account": caller, "agent": account, "keys": keys, "enter": enter });
        w.audit.push(line);
        Ok(r)
    }

    /// A direct write through the object API (`PATCH /v1/objects/{id}`): the kernel's rights,
    /// then the module's `before` hook.
    pub fn patch(&self, caller: &str, id: &str, t: &str, attrs: Value) -> Result<Value, String> {
        let saved = self.w.borrow().clone();
        if !self.w.borrow().may(caller, id, "write") {
            return Err(err("rights.denied", 404));
        }
        let r = self.w.borrow_mut().apply(
            caller,
            &json!([{ "op": "update", "id": id, "types": { t: attrs } }]),
        );
        match &r {
            Ok(_) => self.w.borrow_mut().commit(),
            Err(_) => *self.w.borrow_mut() = saved,
        }
        r
    }

    /// Objects of a type as the caller reads them (`GET /v1/types/{t}/objects`).
    pub fn list(&self, caller: &str, t: &str, where_: &str) -> Result<Vec<Value>, String> {
        let h = Handle {
            w: &self.w,
            me: caller.to_string(),
            read_only: true,
        };
        crate::query_all(&h, t, json!({ "where": where_, "limit": 500 }))
    }

    pub fn get(&self, caller: &str, id: &str) -> Result<Value, String> {
        Handle {
            w: &self.w,
            me: caller.to_string(),
            read_only: true,
        }
        .get(id)
    }

    /// `GET /v1/filters/{name}/events?after=`: events after the cursor the caller may read, or
    /// only the head when `after` is none.
    pub fn events(
        &self,
        caller: &str,
        filter: &str,
        after: Option<u64>,
    ) -> Result<(Vec<Value>, u64), String> {
        let w = self.w.borrow();
        let Some((_, t, _)) = FILTERS.iter().find(|(n, _, _)| *n == filter) else {
            return Err(err("filter.unknown", 404));
        };
        let Some(after) = after else {
            return Ok((Vec::new(), w.seq));
        };
        if after < w.oldest {
            return Err(err("events.gone", 410));
        }
        let mut out = Vec::new();
        for e in w
            .events
            .iter()
            .filter(|e| e.seq > after && e.filter == filter)
        {
            let visible = if w.objs.contains_key(&e.id) {
                w.reads(caller, &e.id)
            } else {
                caller == w.carrier || w.right(caller, "read", t, &e.rooms)
            };
            if visible {
                out.push(json!({ "seq": e.seq, "kind": e.kind, "id": e.id, "filter": e.filter }));
            }
        }
        Ok((out, w.seq))
    }

    /// Drops every event up to now: a cursor from before gets `events.gone`.
    pub fn drop_events(&self) {
        let mut w = self.w.borrow_mut();
        w.events.clear();
        w.seq += 7;
        w.oldest = w.seq;
    }
}
