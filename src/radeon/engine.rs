//! Changing a set of driver settings and putting them back, without knowing about threads,
//! files or ADLX, so it can be tested on a made-up driver.

use super::meta;
use crate::adlx::{Kind, Setting};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Values by "<display id or nothing>/<setting id>".
pub type Values = BTreeMap<String, i32>;

pub fn key(s: &Setting) -> String {
    format!("{}/{}", s.dev, s.id)
}

pub trait Driver {
    fn read(&self) -> Vec<Setting>;
    fn write(&self, dev: &str, id: &str, value: i32) -> Result<(), String>;
    /// The driver may need a moment before a change can be read back.
    fn settle(&self) {}
}

pub fn values(list: &[Setting]) -> Values {
    list.iter().map(|s| (key(s), s.value)).collect()
}

pub fn offered(s: &Setting, v: i32) -> bool {
    match &s.kind {
        Kind::Toggle => v == 0 || v == 1,
        Kind::Number { min, max, step } => v >= *min && v <= *max && (v - min) % step == 0,
        Kind::Choice(o) => o.contains(&v),
    }
}

/// Switches go before their details (a driver may refuse the details of a feature that is
/// off), and what goes off before what goes on: some features exclude each other.
fn rank(s: &Setting, v: i32) -> u8 {
    match (&s.kind, v) {
        (Kind::Toggle, 0) => 0,
        (Kind::Toggle, _) => 1,
        _ if s.id.ends_with(".mode") => 2,
        _ => 3,
    }
}

/// A detail of a switched-off feature: its value changes nothing.
fn idle(s: &Setting, now: &Values) -> bool {
    meta::parent(&s.id).is_some_and(|p| now.get(&format!("{}/{p}", s.dev)) == Some(&0))
}

/// Brings the driver to `want`. Returns what could not be set, in words.
pub fn apply(d: &dyn Driver, want: &Values) -> Vec<String> {
    let mut errors: BTreeMap<String, String> = BTreeMap::new();
    for _ in 0..3 {
        let now = d.read();
        let mut todo: Vec<(&Setting, i32)> = now.iter().filter_map(|s| Some((s, *want.get(&key(s))?))).filter(|(s, v)| s.value != *v && offered(s, *v)).collect();
        if todo.is_empty() {
            break;
        }
        todo.sort_by_key(|(s, v)| rank(s, *v));
        errors.clear();
        for (s, v) in todo {
            if let Err(e) = d.write(&s.dev, &s.id, v) {
                errors.insert(key(s), e);
            }
        }
        d.settle();
    }
    let now = d.read();
    let have = values(&now);
    now.iter()
        .filter_map(|s| Some((s, *want.get(&key(s))?)))
        .filter(|(s, v)| s.value != *v && !idle(s, &have))
        .map(|(s, v)| {
            let label = meta::meta(&s.id).map_or(s.id.as_str(), |m| m.label);
            let why = if !offered(s, v) { "not offered by the driver" } else { errors.get(&key(s)).map_or("the driver changed it back, another feature may exclude it", |e| e.as_str()) };
            format!("{label}: {why}")
        })
        .collect()
}

/// Reads the settings after a change. The driver may leave some or all of them out for a
/// moment; those that were there `before` get a second to come back.
pub fn read_all(d: &dyn Driver, before: &[Setting]) -> Vec<Setting> {
    let mut now = d.read();
    for _ in 0..4 {
        if before.iter().all(|b| now.iter().any(|s| s.dev == b.dev && s.id == b.id)) {
            break;
        }
        d.settle();
        now = d.read();
    }
    now
}

/// A game's settings in force, with what is needed to take them back. Kept in a file, so
/// they are also taken back after a crash.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Active {
    pub exe: String,
    pub title: String,
    /// The driver before the game.
    pub before: Values,
    /// The driver with the game's settings, including what changed as a side effect.
    pub after: Values,
    /// What the game's profile asks for.
    pub profile: Values,
}

impl Active {
    /// The state as it will be, to be saved before anything is changed.
    pub fn plan(exe: &str, title: &str, before: Values, profile: &Values) -> Active {
        let mut after = before.clone();
        after.extend(profile.iter().filter(|(k, _)| before.contains_key(*k)).map(|(k, v)| (k.clone(), *v)));
        Active { exe: exe.into(), title: title.into(), before, after, profile: profile.clone() }
    }

    /// The profile was edited while the game runs. First step, to be saved before anything is
    /// written: the new state as planned, and the values to write.
    pub fn plan_change(&self, now: &Values, profile: &Values) -> (Active, Values) {
        let mut next = Active { profile: profile.clone(), ..self.clone() };
        // What left the profile goes back, unless it was changed by hand meanwhile.
        let mut write: Values = self.profile.keys().filter(|k| !profile.contains_key(*k) && now.get(*k) == self.after.get(*k)).filter_map(|k| Some((k.clone(), *self.before.get(k)?))).collect();
        write.extend(profile.iter().filter(|(k, v)| self.before.contains_key(*k) && self.profile.get(*k) != Some(v)).map(|(k, v)| (k.clone(), *v)));
        next.after.extend(write.clone());
        (next, write)
    }

    /// Second step: writes only what differs. A feature that something in the old profile had
    /// switched off comes back if the new profile allows it.
    pub fn change(&mut self, d: &dyn Driver, write: &Values, removed: bool) -> Vec<String> {
        let mut problems = apply(d, write);
        let now = values(&d.read());
        let side: Values = self.before.iter().filter(|(k, v)| !self.profile.contains_key(*k) && self.after.get(*k).is_some_and(|a| a != *v) && now.get(*k) == self.after.get(*k)).map(|(k, v)| (k.clone(), *v)).collect();
        if removed && !side.is_empty() {
            apply(d, &side);
            problems = apply(d, &self.profile);
        }
        self.after = values(&d.read());
        problems
    }

    /// Puts back what the game's profile changed. Anything changed by hand meanwhile (in
    /// AMD Software) stays as the user left it.
    pub fn restore(&self, d: &dyn Driver) -> Vec<String> {
        let now = values(&d.read());
        let back: Values = self.before.iter().filter(|(k, v)| self.after.get(*k).is_some_and(|a| a != *v) && now.get(*k) == self.after.get(*k)).map(|(k, v)| (k.clone(), *v)).collect();
        // A detail whose old value the driver does not take any more is no loss.
        apply(d, &back).into_iter().filter(|p| !p.ends_with("not offered by the driver")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A driver where Boost and Chill exclude each other and details of a feature that is
    /// off are refused.
    struct Fake(RefCell<Vec<Setting>>);

    impl Fake {
        fn new() -> Fake {
            let s = |id: &str, kind, value| Setting { dev: String::new(), dev_name: String::new(), id: id.into(), kind, value };
            let n = || Kind::Number { min: 30, max: 300, step: 1 };
            Fake(RefCell::new(vec![s("chill.min", n(), 75), s("chill.max", n(), 140), s("chill", Kind::Toggle, 0), s("boost", Kind::Toggle, 1), s("vsync", Kind::Choice(vec![0, 1, 2, 3]), 1), s("aa.level", Kind::Choice(vec![2, 4]), 0)]))
        }
        fn get(&self, id: &str) -> i32 {
            self.0.borrow().iter().find(|s| s.id == id).unwrap().value
        }
    }

    impl Driver for Fake {
        fn read(&self) -> Vec<Setting> {
            self.0.borrow().clone()
        }
        fn write(&self, _: &str, id: &str, value: i32) -> Result<(), String> {
            if id.starts_with("chill.") && self.get("chill") == 0 {
                return Err("Chill is off".into());
            }
            for s in self.0.borrow_mut().iter_mut() {
                if s.id == id {
                    s.value = value;
                } else if value == 1 && (id == "chill" && s.id == "boost" || id == "boost" && s.id == "chill") {
                    s.value = 0;
                }
            }
            Ok(())
        }
    }

    fn v(list: &[(&str, i32)]) -> Values {
        list.iter().map(|(k, v)| (format!("/{k}"), *v)).collect()
    }

    fn play(d: &Fake, profile: &Values) -> (Active, Vec<String>) {
        let mut a = Active::plan("g.exe", "G", values(&d.read()), profile);
        let problems = apply(d, profile);
        a.after = values(&d.read());
        (a, problems)
    }

    #[test]
    fn profile_goes_on_and_back() {
        let d = Fake::new();
        let start = d.read();
        let (a, problems) = play(&d, &v(&[("chill", 1), ("chill.min", 60), ("vsync", 0), ("aa.level", 4)]));
        assert_eq!(problems, Vec::<String>::new());
        assert_eq!((d.get("chill"), d.get("chill.min"), d.get("vsync"), d.get("boost")), (1, 60, 0, 0));
        assert_eq!(a.restore(&d), Vec::<String>::new());
        // Boost, which Chill switched off, is back too.
        assert_eq!((d.get("chill"), d.get("boost"), d.get("vsync")), (0, 1, 1));
        assert_eq!(start.iter().find(|s| s.id == "chill").unwrap().value, 0);
    }

    /// Edits the profile of the running game.
    fn edit(d: &Fake, a: &Active, profile: &Values) -> (Active, Values) {
        let (mut next, write) = a.plan_change(&values(&d.read()), profile);
        let removed = a.profile.keys().any(|k| !profile.contains_key(k));
        assert_eq!(next.change(d, &write, removed), Vec::<String>::new());
        (next, write)
    }

    #[test]
    fn editing_while_the_game_runs() {
        let d = Fake::new();
        let (a, _) = play(&d, &v(&[("chill", 1), ("vsync", 0)]));
        // Only the edited setting is written.
        let (a, write) = edit(&d, &a, &v(&[("chill", 1), ("vsync", 2)]));
        assert_eq!(write, v(&[("vsync", 2)]));
        assert_eq!((d.get("chill"), d.get("boost"), d.get("vsync")), (1, 0, 2));
        // A setting that left the profile goes back; Chill still keeps Boost off.
        let (a, _) = edit(&d, &a, &v(&[("chill", 1)]));
        assert_eq!((d.get("chill"), d.get("boost"), d.get("vsync")), (1, 0, 1));
        // Without Chill, Boost is back.
        let (a, _) = edit(&d, &a, &v(&[("vsync", 3)]));
        assert_eq!((d.get("chill"), d.get("boost"), d.get("vsync")), (0, 1, 3));
        a.restore(&d);
        assert_eq!((d.get("chill"), d.get("boost"), d.get("vsync")), (0, 1, 1));
    }

    #[test]
    fn settings_left_out_for_a_moment() {
        struct Shy(Fake, RefCell<u32>);
        impl Driver for Shy {
            fn read(&self) -> Vec<Setting> {
                let mut n = self.1.borrow_mut();
                *n = n.saturating_sub(1);
                if *n > 0 { Vec::new() } else { self.0.read() }
            }
            fn write(&self, dev: &str, id: &str, value: i32) -> Result<(), String> {
                self.0.write(dev, id, value)
            }
        }
        let all = Fake::new().read();
        assert_eq!(read_all(&Shy(Fake::new(), RefCell::new(3)), &all).len(), all.len());
        // Gone for good (another monitor): accepted in the end.
        assert!(read_all(&Shy(Fake::new(), RefCell::new(99)), &all).is_empty());
    }

    #[test]
    fn hand_made_changes_stay() {
        let d = Fake::new();
        let (a, _) = play(&d, &v(&[("vsync", 0)]));
        d.write("", "vsync", 3).unwrap();
        a.restore(&d);
        assert_eq!(d.get("vsync"), 3);
    }

    #[test]
    fn crash_before_the_result_was_saved() {
        let d = Fake::new();
        let profile = v(&[("vsync", 0), ("gone", 1)]);
        let a = Active::plan("g.exe", "G", values(&d.read()), &profile);
        apply(&d, &profile);
        a.restore(&d);
        assert_eq!(d.get("vsync"), 1);
        // Crashed before anything was written: nothing to put back.
        assert_eq!(a.restore(&d), Vec::<String>::new());
        assert_eq!(d.get("vsync"), 1);
    }

    #[test]
    fn features_that_exclude_each_other_are_reported() {
        let d = Fake::new();
        let problems = apply(&d, &v(&[("boost", 1), ("chill", 1), ("vsync", 9)]));
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("exclude")) && problems.iter().any(|p| p.contains("not offered")));
        // A detail of a feature that stays off is not worth a word.
        assert_eq!(apply(&Fake::new(), &v(&[("chill.min", 60)])), Vec::<String>::new());
    }
}
