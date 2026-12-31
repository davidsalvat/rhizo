//! Every command of the page, and who may ask it (design D6 of
//! `add-web-chat`). One without a row is none, for anybody.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// Whoever is inside: it talks.
    All,
    /// Only a session that is here: it administers, or serves only that.
    Here,
}
use Who::{All, Here};

pub const COMMANDS: &[(&str, Who)] = &[
    ("new", All),
    ("say", All),
    ("start", All),
    ("stop", All),
    ("wake", All),
    ("ideas", All),
    ("use", All),
    ("explain", All),
    ("pin", All),
    ("bring-back", All),
    ("delete", All),
    ("sessions", All),
    // A guest ends only guests': the door looks at that.
    ("end-session", All),
    ("new-with", Here),
    ("model", Here),
    ("models", Here),
    ("unload", Here),
    // The agent that draws cells, and what is done with what it draws.
    ("design", Here),
    ("answer", Here),
    ("choices", Here),
    ("sheet", Here),
    ("make", Here),
    ("keep", Here),
    ("forget", Here),
    ("groups", Here),
    ("rules", Here),
    ("start-group", Here),
    ("summary", Here),
    ("stop-group", Here),
];

/// Who may ask the command `name`, if there is one.
pub fn who(name: &str) -> Option<Who> {
    let mut rows = COMMANDS.iter();
    rows.find(|(of, _)| *of == name).map(|(_, who)| *who)
}
