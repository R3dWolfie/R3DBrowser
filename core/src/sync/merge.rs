//! Deciding what to take from the server, what to send, and who wins when both changed a record.
//! No keys, network or GTK here: everything is given, so every rule can be tested.
use super::mirror::{Known, Pending};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

const DAY: i64 = 24 * 3600 * 1000;
/// How long history is synced for, and how long a device's list of tabs is kept without news of it.
pub const HISTORY_DAYS: i64 = 90;
pub const TABS_DAYS: i64 = 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Bookmarks,
    History,
    Logins,
    Passkeys,
    Cards,
    Addresses,
    Tabs,
}

/// Every collection, in the order they sync and are listed: name on the server, title, and what
/// the settings say under it.
pub const KINDS: &[(Kind, &str, &str, &str)] = &[
    (Kind::Bookmarks, "bookmarks", "Bookmarks", ""),
    (Kind::History, "history", "History", "The last 90 days"),
    (Kind::Logins, "logins", "Passwords", "Your saved logins"),
    (Kind::Passkeys, "passkeys", "Passkeys", ""),
    (Kind::Cards, "cards", "Payment cards", "Never their security codes"),
    (Kind::Addresses, "addresses", "Addresses", ""),
    (Kind::Tabs, "tabs", "Open tabs", "Lists this computer's tabs on your other devices"),
];

impl Kind {
    /// The kinds that a version of the browser has at the least. The Linux and the Windows
    /// version have cards, addresses and passkeys besides.
    pub const EVERYWHERE: &[Kind] = &[Kind::Bookmarks, Kind::History, Kind::Logins, Kind::Tabs];

    pub fn name(self) -> &'static str {
        KINDS.iter().find(|k| k.0 == self).expect("every kind is listed").1
    }

    /// When the server drops a record by itself, in milliseconds: history falls out of its 90
    /// days, and a device that is never seen again takes its tabs with it. `changed` is the
    /// record's own time.
    pub fn expires(self, value: Option<&Value>, changed: i64) -> Option<i64> {
        match self {
            Kind::History => Some(value.and_then(|v| v["last"].as_i64()).map_or(changed, |last| last * 1000) + HISTORY_DAYS * DAY),
            Kind::Tabs => Some(changed + TABS_DAYS * DAY),
            _ => None,
        }
    }

    /// Both sides changed the record, to different things. Returns what it becomes (`None` for
    /// deleted) and records to add besides. `taken` tells whether a natural id is in use here.
    fn resolve(self, natural: &str, here: (Option<&Value>, i64), there: (Option<&Value>, i64), taken: &dyn Fn(&str) -> bool) -> (Option<Value>, Vec<(String, Value)>) {
        // The one changed last wins. The server's on a tie, so that two devices agree.
        let (first, last) = if here.1 > there.1 { (there.0, here.0) } else { (here.0, there.0) };
        match (self, here.0, there.0) {
            // A visit on either side is a visit: nothing is chosen, both are counted.
            (Kind::History, Some(a), Some(b)) => {
                let newer = if a["last"].as_i64() > b["last"].as_i64() { a } else { b };
                let most = |name: &str| a[name].as_i64().max(b[name].as_i64()).unwrap_or(0);
                (Some(json!({ "title": newer["title"], "visits": most("visits"), "last": most("last") })), vec![])
            }
            // A password is never dropped: the older one stays as a login of its own.
            (Kind::Logins, Some(_), Some(_)) => {
                let (first, last) = (first.expect("both exist"), last.expect("both exist"));
                let mut copy = format!("{natural} (other password)");
                let mut n = 2;
                while taken(&copy) {
                    copy = format!("{natural} (other password {n})");
                    n += 1;
                }
                (Some(last.clone()), vec![(copy, first.clone())])
            }
            // Deleted on one side, given a new password on the other: it is still wanted.
            (Kind::Logins, one, other) => (one.or(other).cloned(), vec![]),
            _ => (last.cloned(), vec![]),
        }
    }
}

/// A record as it is on this device.
#[derive(Clone, Debug)]
pub struct Local {
    pub natural: String,
    pub value: Value,
    pub hash: Vec<u8>,
}

/// A record as the server sent it, opened.
#[derive(Clone, Debug)]
pub struct Remote {
    pub modified: i64,
    /// Missing in a tombstone.
    pub natural: Option<String>,
    /// When it was changed, by the clock of the device that did.
    pub changed: i64,
    pub value: Option<Value>,
    /// Empty for a tombstone.
    pub hash: Vec<u8>,
}

/// A record to send.
#[derive(Clone, Debug, PartialEq)]
pub struct Out {
    pub id: String,
    /// The server's version this replaces, or 0 for none.
    pub base: i64,
    pub natural: Option<String>,
    pub changed: i64,
    pub value: Option<Value>,
}

#[derive(Default, Debug)]
pub struct Plan {
    /// To do on this device: set a record, or delete it.
    pub apply: Vec<(String, Option<Value>)>,
    pub upload: Vec<Out>,
    /// What both sides have in common from now on.
    pub agreed: Vec<(String, Known)>,
    /// Records were added on this device that still have to be sent.
    pub again: bool,
}

/// Compares, per record, this device (`local`), the server's news (`remote`) and what both last
/// agreed on (`known`). `pending` says when each local change was noticed; `hash` fingerprints a value.
pub fn merge(
    kind: Kind,
    local: &HashMap<String, Local>,
    known: &HashMap<String, Known>,
    pending: &Pending,
    remote: &HashMap<String, Remote>,
    now: i64,
    hash: &dyn Fn(&Value) -> Vec<u8>,
) -> Plan {
    let mut plan = Plan::default();
    let taken = |natural: &str| local.values().any(|l| l.natural == natural);
    let ids: BTreeSet<&String> = local.keys().chain(known.keys()).chain(remote.keys()).collect();
    for id in ids {
        let (here, before) = (local.get(id), known.get(id));
        let here_hash = here.map_or(&[][..], |l| &l.hash);
        let changed_here = here_hash != before.map_or(&[][..], |k| &k.hash);
        let noticed = pending.get(id).map_or(now, |p| p.1);
        // A record that comes back exactly as it was sent is no news.
        let Some(there) = remote.get(id).filter(|r| before.is_none_or(|k| k.modified != r.modified)) else {
            if changed_here {
                plan.upload.push(Out {
                    id: id.clone(),
                    base: before.map_or(0, |k| k.modified),
                    natural: here.map(|l| l.natural.clone()),
                    changed: noticed,
                    value: here.map(|l| l.value.clone()),
                });
            }
            continue;
        };
        let agreed = Known { hash: there.hash.clone(), modified: there.modified, expires: kind.expires(there.value.as_ref(), there.changed) };
        plan.agreed.push((id.clone(), agreed));
        let Some(natural) = here.map(|l| l.natural.clone()).or(there.natural.clone()) else {
            continue; // Deleted there, and not here to begin with.
        };
        if there.hash == here_hash {
            continue;
        }
        if !changed_here {
            plan.apply.push((natural, there.value.clone()));
            continue;
        }
        let (result, extra) = kind.resolve(&natural, (here.map(|l| &l.value), noticed), (there.value.as_ref(), there.changed), &taken);
        let result_hash = result.as_ref().map(hash).unwrap_or_default();
        if result_hash != there.hash {
            // Later than both, so that it also wins on the devices that hold the other one.
            let changed = noticed.max(there.changed + 1);
            plan.upload.push(Out { id: id.clone(), base: there.modified, natural: result.as_ref().map(|_| natural.clone()), changed, value: result.clone() });
        }
        if result_hash != here_hash {
            plan.apply.push((natural, result));
        }
        plan.again |= !extra.is_empty();
        plan.apply.extend(extra.into_iter().map(|(natural, value)| (natural, Some(value))));
    }
    plan
}

/// The same text for the same value, whatever order its fields came in.
pub fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut fields: Vec<_> = map.iter().collect();
            fields.sort_by_key(|field| field.0);
            let fields: Vec<String> = fields.iter().map(|(name, value)| format!("{}:{}", Value::from(name.as_str()), canonical(value))).collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(value: &Value) -> Vec<u8> {
        canonical(value).into_bytes()
    }

    #[derive(Default)]
    struct Case {
        local: HashMap<String, Local>,
        known: HashMap<String, Known>,
        pending: Pending,
        remote: HashMap<String, Remote>,
    }

    impl Case {
        /// A record here, with the natural id as its id.
        fn here(mut self, id: &str, value: Value) -> Self {
            self.local.insert(id.into(), Local { natural: id.into(), hash: hash(&value), value });
            self
        }
        /// What both sides agreed on at server version `modified`.
        fn before(mut self, id: &str, value: Option<Value>, modified: i64) -> Self {
            self.known.insert(id.into(), Known { hash: value.as_ref().map(hash).unwrap_or_default(), modified, expires: None });
            self
        }
        fn there(mut self, id: &str, value: Option<Value>, modified: i64, changed: i64) -> Self {
            let natural = value.as_ref().map(|_| id.to_string());
            self.remote.insert(id.into(), Remote { modified, natural, changed, hash: value.as_ref().map(hash).unwrap_or_default(), value });
            self
        }
        fn noticed(mut self, id: &str, at: i64) -> Self {
            self.pending.insert(id.into(), (vec![], at));
            self
        }
        fn plan(&self, kind: Kind) -> Plan {
            merge(kind, &self.local, &self.known, &self.pending, &self.remote, 1000, &hash)
        }
    }

    fn title(text: &str) -> Value {
        json!({ "title": text })
    }

    fn out(id: &str, base: i64, changed: i64, value: Option<Value>) -> Out {
        Out { id: id.into(), base, natural: value.as_ref().map(|_| id.to_string()), changed, value }
    }

    #[test]
    fn one_side_changed() {
        // New here: sent. New there: taken.
        let plan = Case::default().here("a", title("A")).there("b", Some(title("B")), 7, 5).plan(Kind::Bookmarks);
        assert_eq!(plan.upload, [out("a", 0, 1000, Some(title("A")))]);
        assert_eq!(plan.apply, [("b".to_string(), Some(title("B")))]);
        assert_eq!(plan.agreed, [("b".to_string(), Known { hash: hash(&title("B")), modified: 7, expires: None })]);

        // Nothing changed: nothing to do.
        let same = Case::default().here("a", title("A")).before("a", Some(title("A")), 3);
        let plan = same.plan(Kind::Bookmarks);
        assert!(plan.upload.is_empty() && plan.apply.is_empty() && plan.agreed.is_empty());

        // Changed here, with the time it was noticed and the version it replaces.
        let plan = Case::default().here("a", title("A2")).before("a", Some(title("A")), 3).noticed("a", 400).plan(Kind::Bookmarks);
        assert_eq!(plan.upload, [out("a", 3, 400, Some(title("A2")))]);
        // Deleted here: a tombstone goes out.
        let plan = Case::default().before("a", Some(title("A")), 3).plan(Kind::Bookmarks);
        assert_eq!(plan.upload, [out("a", 3, 1000, None)]);
        // A tombstone both know of stays quiet.
        assert!(Case::default().before("a", None, 4).plan(Kind::Bookmarks).upload.is_empty());

        // Changed there, deleted there.
        let plan = same.there("a", Some(title("A3")), 9, 5).plan(Kind::Bookmarks);
        assert_eq!((plan.apply, plan.upload), (vec![("a".to_string(), Some(title("A3")))], vec![]));
        let plan = Case::default().here("a", title("A")).before("a", Some(title("A")), 3).there("a", None, 9, 5).plan(Kind::Bookmarks);
        assert_eq!((plan.apply, plan.upload), (vec![("a".to_string(), None)], vec![]));
        assert_eq!(plan.agreed[0].1, Known { hash: vec![], modified: 9, expires: None });
        // Deleted there, never here: only noted.
        let plan = Case::default().there("a", None, 9, 5).plan(Kind::Bookmarks);
        assert!(plan.apply.is_empty() && plan.upload.is_empty() && plan.agreed.len() == 1);

        // What this device sent comes back with the next fetch: that is not news.
        let echo = Case::default().here("a", title("A")).before("a", Some(title("A")), 9).there("a", Some(title("A")), 9, 5);
        assert!(echo.plan(Kind::Bookmarks).agreed.is_empty());
    }

    #[test]
    fn the_last_change_wins() {
        let both = || Case::default().here("a", title("here")).before("a", Some(title("old")), 3);
        // Changed there later than here: theirs is taken and nothing is sent.
        let plan = both().noticed("a", 100).there("a", Some(title("there")), 9, 200).plan(Kind::Bookmarks);
        assert_eq!((plan.apply, plan.upload), (vec![("a".to_string(), Some(title("there")))], vec![]));
        // Changed here later: ours is sent over theirs, and nothing changes here.
        let plan = both().noticed("a", 300).there("a", Some(title("there")), 9, 200).plan(Kind::Bookmarks);
        assert_eq!(plan.upload, [out("a", 9, 300, Some(title("here")))]);
        assert!(plan.apply.is_empty());
        assert_eq!(plan.agreed[0].1.modified, 9);
        // At the same moment the server's wins, so that every device ends up the same.
        let plan = both().noticed("a", 200).there("a", Some(title("there")), 9, 200).plan(Kind::Bookmarks);
        assert_eq!(plan.apply, [("a".to_string(), Some(title("there")))]);

        // A deletion is a change like any other.
        let plan = both().noticed("a", 100).there("a", None, 9, 200).plan(Kind::Bookmarks);
        assert_eq!((plan.apply, plan.upload), (vec![("a".to_string(), None)], vec![]));
        let plan = both().noticed("a", 300).there("a", None, 9, 200).plan(Kind::Bookmarks);
        assert_eq!(plan.upload, [out("a", 9, 300, Some(title("here")))]);
        let deleted_here = Case::default().before("a", Some(title("old")), 3).noticed("a", 300).there("a", Some(title("there")), 9, 200);
        assert_eq!(deleted_here.plan(Kind::Bookmarks).upload, [out("a", 9, 300, None)]);

        // Both made the same change: nothing to do but note it.
        let plan = both().there("a", Some(title("here")), 9, 200).plan(Kind::Bookmarks);
        assert!(plan.apply.is_empty() && plan.upload.is_empty() && plan.agreed.len() == 1);
        // On a device's first sync nothing here was "changed last": what it had before counts as old.
        let first = Case::default().here("a", title("here")).noticed("a", 0).there("a", Some(title("there")), 9, 200);
        assert_eq!(first.plan(Kind::Bookmarks).apply, [("a".to_string(), Some(title("there")))]);
    }

    #[test]
    fn no_password_is_lost() {
        let password = |text: &str| json!({ "password": text });
        let login = "https://example.com\nme";
        let both = |noticed| {
            Case::default().here(login, password("here")).before(login, Some(password("old")), 3).noticed(login, noticed).there(login, Some(password("there")), 9, 200)
        };
        // Theirs is newer: it becomes the login, and ours is kept beside it.
        let plan = both(100).plan(Kind::Logins);
        let copy = format!("{login} (other password)");
        assert_eq!(plan.apply, [(login.to_string(), Some(password("there"))), (copy.clone(), Some(password("here")))]);
        assert!(plan.upload.is_empty() && plan.again, "the copy is sent in the next round");
        // Ours is newer: it is sent, and theirs is kept beside it.
        let plan = both(300).plan(Kind::Logins);
        assert_eq!(plan.upload, [out(login, 9, 300, Some(password("here")))]);
        assert_eq!(plan.apply, [(copy.clone(), Some(password("there")))]);
        // A copy from an earlier conflict is not written over.
        let plan = both(100).here(&copy, password("earlier")).before(&copy, Some(password("earlier")), 4).plan(Kind::Logins);
        assert_eq!(plan.apply[1], (format!("{login} (other password 2)"), Some(password("here"))));

        // Deleted on one side and changed on the other: kept, whichever was later.
        let deleted_there = |noticed| {
            Case::default().here(login, password("here")).before(login, Some(password("old")), 3).noticed(login, noticed).there(login, None, 9, 200)
        };
        for noticed in [100, 300] {
            let plan = deleted_there(noticed).plan(Kind::Logins);
            assert_eq!(plan.upload, [out(login, 9, noticed.max(201), Some(password("here")))]);
            assert!(plan.apply.is_empty());
        }
        let deleted_here = Case::default().before(login, Some(password("old")), 3).noticed(login, 300).there(login, Some(password("there")), 9, 200);
        let plan = deleted_here.plan(Kind::Logins);
        assert_eq!((plan.apply, plan.upload), (vec![(login.to_string(), Some(password("there")))], vec![]));
        // The same password on both sides is no conflict.
        let same = Case::default().here(login, password("same")).noticed(login, 0).there(login, Some(password("same")), 9, 200);
        let plan = same.plan(Kind::Logins);
        assert!(plan.apply.is_empty() && plan.upload.is_empty() && !plan.again);
    }

    #[test]
    fn history_adds_up_and_expires() {
        let visit = |title: &str, visits: i64, last: i64| json!({ "title": title, "visits": visits, "last": last });
        let case = Case::default()
            .here("u", visit("Here", 5, 2000))
            .before("u", Some(visit("Old", 3, 1000)), 3)
            .there("u", Some(visit("There", 4, 3000)), 9, 200);
        let plan = case.plan(Kind::History);
        let merged = visit("There", 5, 3000);
        assert_eq!(plan.apply, [("u".to_string(), Some(merged.clone()))]);
        assert_eq!(plan.upload, [out("u", 9, 1000, Some(merged))]);
        // The server drops a page 90 days after its last visit, and a tombstone 90 days after it was made.
        assert_eq!(plan.agreed[0].1.expires, Some(3000 * 1000 + 90 * DAY));
        assert_eq!(Kind::History.expires(None, 500), Some(500 + 90 * DAY));
        assert_eq!(Kind::Tabs.expires(Some(&json!({})), 500), Some(500 + 30 * DAY));
        assert_eq!(Kind::Logins.expires(Some(&json!({})), 500), None);
    }

    #[test]
    fn the_same_value_reads_the_same() {
        let a: Value = serde_json::from_str(r#"{"b":[1,{"y":null,"x":"é\"\n"}],"a":true}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"a":true,"b":[1,{"x":"é\"\n","y":null}]}"#).unwrap();
        assert_eq!(canonical(&a), canonical(&b));
        assert_eq!(canonical(&a), r#"{"a":true,"b":[1,{"x":"é\"\n","y":null}]}"#);
        assert_ne!(canonical(&json!({ "a": 1 })), canonical(&json!({ "a": "1" })));
        assert_eq!(KINDS.iter().map(|k| k.1).collect::<BTreeSet<_>>().len(), KINDS.len());
        assert!(KINDS.iter().all(|k| k.0.name() == k.1 && k.1.bytes().all(|b| b.is_ascii_lowercase())));
    }
}
