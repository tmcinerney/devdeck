//! devdeck as a library, so integration tests and the binary share one crate.

pub mod actions;
pub mod alerts;
pub mod args;
pub mod backlog;
pub mod cli;
pub mod completion;
pub mod config;
pub mod demo;
pub mod discovery;
mod disk;
pub mod groups;
pub mod health;
pub mod jump;
pub mod launcher;
pub mod loglevel;
pub mod mcp;
mod poll;
pub mod ports;
pub mod protocol;
pub mod resources;
pub mod skill;
pub mod stream;
pub mod theme;
pub mod trust;
pub mod ui;
pub mod worktrees;
