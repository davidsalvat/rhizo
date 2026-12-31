//! `cargo xtask questions` (change `measure-chat-answers`): fixed tasks asked
//! of a real model through `rhizo chat`, to compare the instructions the agent
//! gives it. Not run in CI: it needs a model.

pub mod counts;
pub mod relay;
pub mod tasks;
