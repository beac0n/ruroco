//! How a command ended: one byte from the commander to the server, and on to the client.

use anyhow::bail;
use std::fmt::{Display, Formatter};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CommandResult {
    Succeeded = 1,
    Failed = 2,
    TimedOut = 3,
    UnknownCommand = 4,
    AddressNotAllowed = 5,
    CommanderUnreachable = 6,
    NoResult = 7,
}

impl From<CommandResult> for u8 {
    fn from(result: CommandResult) -> Self {
        result as u8
    }
}

impl TryFrom<u8> for CommandResult {
    type Error = anyhow::Error;

    fn try_from(value: u8) -> anyhow::Result<Self> {
        Ok(match value {
            1 => Self::Succeeded,
            2 => Self::Failed,
            3 => Self::TimedOut,
            4 => Self::UnknownCommand,
            5 => Self::AddressNotAllowed,
            6 => Self::CommanderUnreachable,
            7 => Self::NoResult,
            other => bail!("Unknown command result {other}"),
        })
    }
}

impl Display for CommandResult {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Succeeded => "the command was successful",
            Self::Failed => "the command failed",
            Self::TimedOut => "the command took too long and was stopped",
            Self::UnknownCommand => "the server has no command with this name",
            Self::AddressNotAllowed => {
                "the server does not run commands for this IP address, it is not a public one"
            }
            Self::CommanderUnreachable => "the server could not reach the commander",
            Self::NoResult => "the commander did not report a result",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_every_known_byte_survives_a_roundtrip() {
        for byte in 1..=7u8 {
            assert_eq!(u8::from(CommandResult::try_from(byte).unwrap()), byte);
        }
    }

    #[test]
    fn test_unknown_bytes_are_rejected() {
        for byte in [0, 8, 255] {
            assert!(CommandResult::try_from(byte).is_err());
        }
    }
}
