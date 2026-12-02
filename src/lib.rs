//! `vlt`: a fast, read-only terminal UI for HashiCorp Vault KV v2.

pub mod app;
pub mod cache;
pub mod check;
pub mod cli;
pub mod clipboard;
pub mod config;
#[cfg(test)]
mod docs;
pub mod escape;
pub mod index;
pub mod input;
pub mod keymap;
pub mod logging;
pub mod search;
pub mod share;
pub mod target;
pub mod ui;
pub mod vault;
pub mod worker;
