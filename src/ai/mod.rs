//! Claude Code and Codex answer one structured question.
//!
//! Both run with the user's own login, but as a plain text model: no tools, no
//! settings or plugins of the user, an empty working folder. What they read
//! includes files from strangers (a README, a release), so an answer is only
//! ever data that the caller checks; it cannot do anything by itself.

pub mod choice;
pub mod models;
pub mod reader;
pub mod request;
