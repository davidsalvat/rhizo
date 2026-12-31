//! The second confirmation of what takes something away (design D2 of
//! `add-web-models`): the first request gets a number, and only another with
//! it acts.

use super::door::Digest;
use super::lock;
use crate::keys;
use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a number works.
const LASTS: Duration = Duration::from_secs(60);

/// The numbers given and not used, one for each session at most.
#[derive(Default)]
pub struct Confirm(Mutex<Vec<Asked>>);

struct Asked {
    session: Digest,
    number: String,
    /// The action and all that it affects.
    what: Value,
    when: Instant,
}

impl Confirm {
    /// `None` if `number` is the one that `session` got for `what`, which is
    /// used up; a new one if not.
    pub fn ask(
        &self,
        session: Digest,
        number: Option<&str>,
        what: Value,
        now: Instant,
    ) -> Result<Option<String>, String> {
        let mut all = lock(&self.0);
        all.retain(|a| now.saturating_duration_since(a.when) < LASTS);
        let mine = all.iter().position(|a| a.session == session);
        let mine = mine.map(|at| all.swap_remove(at));
        if mine.is_some_and(|a| Some(&*a.number) == number && a.what == what) {
            return Ok(None);
        }
        let new = format!("{:032x}", u128::from_ne_bytes(keys::random()?));
        all.push(Asked {
            session,
            number: new.clone(),
            what,
            when: now,
        });
        Ok(Some(new))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Spec `web-models`, "Without the number" and "Something changed
    /// meanwhile".
    #[test]
    fn a_number_works_once_for_what_it_was_given() {
        let confirm = Confirm::default();
        let now = Instant::now();
        let (one, two) = ([1; 32], [2; 32]);
        let ask = |session, number: Option<&str>, what: &str, after| {
            let now = now + Duration::from_secs(after);
            confirm.ask(session, number, json!(what), now).unwrap()
        };
        let new = || ask(one, None, "a", 0).unwrap();
        let number = new();
        assert_eq!(ask(one, Some(&number), "a", 59), None);
        assert!(ask(one, Some(&number), "a", 59).is_some(), "used");
        let number = new();
        assert!(ask(one, Some(&number), "a", 60).is_some(), "too late");
        let number = new();
        assert!(ask(one, Some(&number), "b", 0).is_some(), "another action");
        assert!(ask(one, Some(&number), "a", 0).is_some(), "it was tried");
        let number = new();
        assert!(ask(two, Some(&number), "a", 0).is_some(), "another session");
        assert_eq!(ask(one, Some(&number), "a", 0), None, "its own still works");
        new();
        assert!(ask(one, Some(""), "a", 0).is_some());
    }
}
