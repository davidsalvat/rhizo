//! When the way a model takes is looked at, and in which words (design D4 of
//! `guide-chat-agents`): a request of its own, apart from the conversation,
//! that challenges the way without answering the task.

use crate::json::Json;
use crate::tools::as_text;

/// The argument of every tool that says how many more calls are needed.
pub const CALLS_LEFT: &str = r#""calls_left": {"type": "integer", "description": "How many more calls you expect to need."}"#;
pub const NAME: &[u8] = b"calls_left";

/// The least a soft limit is, and what it is if the model says nothing.
const LEAST: u32 = 4;
const UNTOLD: u32 = 8;
/// How many reviews a message has at most.
const REVIEWS: u32 = 2;
/// The most bytes of one that the model gets.
const LONGEST: usize = 1 << 10;

/// The question of a review, after all that was said and done.
pub const QUESTION: &[u8] = b"Stop for a moment and review this work as a senior colleague would who sees it for the first time. Do not call any tool, do not answer the task and do not guess its result: you do not know it. In 120 words at most:\n\
- What was asked, and does the work still go there?\n\
- What do the attempts so far have in common?\n\
- Where was it lazy: guessed instead of worked out, took something as true without looking, ignored an error, tried the same again?\n\
- Name two other ways to go on, the most direct first.";

/// What the model reads of a review.
pub fn said(review: &[u8]) -> Vec<u8> {
    [
        b"A review of your work so far, not from the user:\n",
        review,
        b"\n\nGo on with the task of the user. Take from the review what helps.",
    ]
    .concat()
}

/// As much of `review` as the model gets, whole characters.
pub fn cut(review: &[u8]) -> &[u8] {
    match review.len() {
        ..=LONGEST => review,
        _ => {
            let end = (0..=LONGEST).rev().find(|&i| review[i] & 0xc0 != 0x80);
            &review[..end.unwrap_or(0)]
        }
    }
}

/// How far a message's work is from its next review.
#[derive(Debug)]
pub struct Pace {
    /// No more than this, half of the message's requests.
    most: u32,
    limit: Option<u32>,
    spent: u32,
    reviews: u32,
}

impl Pace {
    pub fn new(requests: u32) -> Self {
        Self {
            most: (requests / 2).max(LEAST),
            limit: None,
            spent: 0,
            reviews: 0,
        }
    }

    /// The model expects to need `calls` more: the first one it says sets
    /// the limit, with half as many again to spare.
    pub fn expects(&mut self, calls: &Json) {
        let calls = std::str::from_utf8(&as_text(calls))
            .ok()
            .and_then(|t| t.trim().parse::<u32>().ok());
        if let (None, Some(calls)) = (self.limit, calls) {
            let room = calls.saturating_add(calls / 2).saturating_add(2);
            self.limit = Some(self.spent.saturating_add(room));
        }
    }

    /// A round of calls was made, which got `stuck` or not. Whether a review
    /// is due, `now` if whatever the limit.
    pub fn spend(&mut self, stuck: bool, now: bool) -> bool {
        self.spent += 1 + u32::from(stuck);
        let limit = self.limit.unwrap_or(UNTOLD).clamp(LEAST, self.most);
        self.reviews < REVIEWS && (now || self.spent >= limit)
    }

    /// One was made: the next is as far away again.
    pub fn reviewed(&mut self) {
        self.reviews += 1;
        self.spent = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The round after which the next review is due, all of them `stuck` or
    /// not.
    fn due(pace: &mut Pace, stuck: bool) -> u32 {
        (1..100)
            .find(|_| pace.spend(stuck, false))
            .expect("one is due")
    }

    /// What `text` as the first number given makes of a message of 30
    /// requests.
    fn told(text: &str) -> u32 {
        let mut pace = Pace::new(30);
        pace.expects(&Json::Number(text.into()));
        // A model does not give itself more.
        pace.expects(&Json::Number(b"9".into()));
        due(&mut pace, false)
    }

    #[test]
    fn the_limit_is_what_the_model_expects_within_bounds() {
        assert_eq!(due(&mut Pace::new(30), false), UNTOLD);
        assert_eq!(told("4"), 8);
        assert_eq!(told("6"), 11);
        assert_eq!(told("0"), LEAST);
        assert_eq!(told("4294967295"), 15);
        let nine = 9 + 9 / 2 + 2;
        for no_number in ["-1", "2.5", "many", ""] {
            assert_eq!(told(no_number), nine, "{no_number}");
        }
        assert_eq!(due(&mut Pace::new(8), false), LEAST);
    }

    #[test]
    fn who_is_stuck_is_reviewed_sooner_and_nobody_more_than_twice() {
        let mut pace = Pace::new(30);
        assert_eq!(due(&mut pace, true), UNTOLD / 2);
        pace.reviewed();
        assert_eq!(due(&mut pace, false), UNTOLD, "as far away again");
        pace.reviewed();
        assert!((0..100).all(|_| !pace.spend(true, true)));
        assert!(
            Pace::new(30).spend(true, true),
            "a repetition does not wait"
        );
    }

    #[test]
    fn a_long_review_is_cut_between_characters() {
        let long = "\u{f1}".repeat(LONGEST);
        let short = [b"a", long.as_bytes()].concat();
        assert_eq!(cut(&short).len(), LONGEST - 1);
        assert!(std::str::from_utf8(cut(&short)).is_ok());
        assert_eq!(cut(b"short"), b"short");
    }
}
