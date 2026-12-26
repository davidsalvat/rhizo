//! The places of scoped requests on their way to the kernel, and whose turn
//! it is when one is free (design D5 of `requests-leave-the-cpu`), so that a
//! busy scope neither fills the operator's way nor another scope's.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender, channel};

/// Most scoped requests sent and not answered, those of all scopes.
pub const PLACES: usize = 64;
/// Most of one scope: some requests are answered late.
pub const PER_SCOPE: usize = 64;

#[derive(Default)]
struct Scope {
    /// The places it has.
    places: usize,
    /// Its requests that wait for one, in the order they came.
    waiting: VecDeque<Sender<()>>,
    /// When it last got a place; 0 if never.
    last: u64,
}

/// By scope: the cell at its root.
#[derive(Default)]
pub struct Turns {
    scopes: HashMap<u32, Scope>,
    /// The scope of each request sent, by the relay's identifier.
    sent: HashMap<u32, u32>,
    given: u64,
}

impl Turns {
    /// A request of the scope of `root` waits for a place: it has one once
    /// what is returned says so.
    pub fn wait(&mut self, root: u32) -> Receiver<()> {
        let (place, turn) = channel();
        let scope = self.scopes.entry(root).or_default();
        scope.waiting.push_back(place);
        self.give();
        turn
    }

    /// The request of `root` that has a place is `id` from now on.
    pub fn sent(&mut self, root: u32, id: u32) {
        self.sent.insert(id, root);
    }

    /// Request `id` was answered, if it is one that has a place.
    pub fn answered(&mut self, id: u32) {
        if let Some(root) = self.sent.remove(&id) {
            self.leave(root);
        }
    }

    /// No request sent will be answered.
    pub fn lost(&mut self) {
        for root in std::mem::take(&mut self.sent).into_values() {
            self.leave(root);
        }
    }

    /// A request of `root` leaves its place.
    pub fn leave(&mut self, root: u32) {
        if let Some(scope) = self.scopes.get_mut(&root) {
            scope.places -= 1;
        }
        self.give();
    }

    /// Gives the free places: each to the oldest request of the scope that
    /// got none for the longest time.
    fn give(&mut self) {
        while self.scopes.values().map(|s| s.places).sum::<usize>() < PLACES {
            let waits = |s: &&mut Scope| s.places < PER_SCOPE && !s.waiting.is_empty();
            let waiting = self.scopes.values_mut().filter(waits);
            let Some(scope) = waiting.min_by_key(|s| s.last) else {
                break;
            };
            self.given += 1;
            scope.last = self.given;
            // Who waits takes it, and gives it back.
            let taken = scope.waiting.pop_front().map(|w| w.send(()));
            scope.places += usize::from(taken == Some(Ok(())));
        }
        let idle = |s: &Scope| s.places == 0 && s.waiting.is_empty();
        if self.scopes.values().all(idle) {
            self.scopes.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(turn: &Receiver<()>) -> bool {
        turn.try_recv().is_ok()
    }

    /// A scope has 8 places, all of them 16, and one that asks once gets the
    /// next, before more of those that keep asking.
    #[test]
    fn a_scope_that_asks_once_is_next() {
        let mut turns = Turns::default();
        let first: Vec<_> = (0..20).map(|_| turns.wait(1)).collect();
        let second: Vec<_> = (0..20).map(|_| turns.wait(2)).collect();
        for of in [&first, &second] {
            assert!(of[..PER_SCOPE].iter().all(has));
            assert!(!of[PER_SCOPE..].iter().any(has));
        }
        let once = turns.wait(3);
        assert!(!has(&once));
        turns.leave(1);
        assert!(has(&once) && !has(&first[PER_SCOPE]));
        // Then who waited longest, in the order it asked.
        turns.leave(1);
        assert!(has(&first[PER_SCOPE]) && !has(&first[PER_SCOPE + 1]));
    }

    /// Scopes that ask again as soon as they are answered do not pass one
    /// that waits, though they never have two requests waiting.
    #[test]
    fn who_asks_again_passes_nobody() {
        let mut turns = Turns::default();
        let mut others: VecDeque<_> = (0..PLACES as u32).map(|r| (r, turns.wait(r))).collect();
        let waits: Vec<_> = (0..3).map(|_| turns.wait(99)).collect();
        for turn in &waits {
            assert!(!has(turn));
            for _ in 0..=PLACES {
                if let Some(at) = others.iter().position(|(_, t)| has(t)) {
                    let (root, _) = others.remove(at).expect("found above");
                    turns.leave(root);
                    others.push_back((root, turns.wait(root)));
                }
            }
            assert!(has(turn));
        }
    }

    /// Answers and a lost connection leave no place taken, and answering
    /// twice frees one.
    #[test]
    fn places_come_back() {
        let mut turns = Turns::default();
        for round in 0..3 {
            for id in 0..PER_SCOPE as u32 {
                assert!(has(&turns.wait(1)));
                turns.sent(1, id);
            }
            let next = turns.wait(1);
            assert!(!has(&next));
            turns.answered(99);
            assert!(!has(&next));
            turns.answered(0);
            turns.answered(0);
            assert!(has(&next));
            assert!(!has(&turns.wait(1)), "round {round}");
            turns.leave(1);
            turns.lost();
        }
        assert!(turns.scopes.is_empty() && turns.sent.is_empty());
    }
}
