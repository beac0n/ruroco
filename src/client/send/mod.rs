pub mod core;
#[cfg(test)]
pub(crate) mod fake_server;
mod network;

pub use core::{SendOutcome, Sender};
