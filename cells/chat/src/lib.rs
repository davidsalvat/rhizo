//! The static agent of `rhizo chat` (spec `workloads`, "Static chat
//! agent"; change `chat-agent-in-rust`): the conversation mode of
//! `cells/python/agent_chat.py` without CPython.
//!
//! It answers each line of its input through an OpenAI-compatible
//! chat-completions API, calling its tools as often as the model asks. It
//! prints the lines of `agent_chat.py`: the model's answers, each tool call as
//! `  [tool] NAME` with its arguments and result indented below, `\x1eready`
//! once it reads its input and `\x1eturn model_ns=M agent_ns=A` after each
//! answer. It asks for each answer in pieces and shows them as they come, the
//! model's thinking in lines that start with `\x1ethink ` (change
//! `stream-answers`).
//!
//! With `--tools bun` its tools run in another cell ([`far`]).
//!
//! It tells the model of calls that repeat, and runs none a third time
//! ([`repeats`]).
//!
//! A model that works long on a message, or is stuck, is asked to review its
//! way ([`review`]).
//!
//! With skills in `/skills` it also tells the model of them ([`skills`]),
//! which `agent_chat.py` does not.
//!
//! What the model's server sends is not trusted: [`http`] and [`json`]
//! read it within bounds, and past one the turn fails and the conversation
//! goes on.

#![forbid(unsafe_code)]

pub mod agent;
pub mod errors;
pub mod far;
pub mod http;
pub mod json;
pub mod model;
mod repeats;
mod review;
pub mod skills;
pub mod tools;
