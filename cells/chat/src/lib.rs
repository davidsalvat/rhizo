//! The static agent of `rhizo chat` (change `chat-agent-in-rust`); so far
//! its readers. The program itself is still `cells/c/chat.c`.
//!
//! What the model's server sends is not trusted: [`http`] and [`json`]
//! read it within bounds.

#![forbid(unsafe_code)]

pub mod errors;
pub mod http;
pub mod json;
