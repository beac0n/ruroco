use crate::common::command_result::CommandResult;
use crate::common::protocol::serialization::{deserialize_ip, serialize_ip};
use crate::common::protocol::{ACCEPTED, ANSWER, CHALLENGE, FINISHED, NONCE_SIZE, PLAINTEXT_SIZE};
use anyhow::bail;
use std::net::IpAddr;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum HandshakeKind {
    Challenge,
    Answer,
    Accepted,
    Finished(CommandResult),
}

/// Every message after the initial `ClientData`: they only differ in `kind`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Handshake {
    pub(crate) kind: HandshakeKind,
    pub(crate) counter: u128,
    pub(crate) nonce: [u8; NONCE_SIZE],
    pub(crate) client_ip: IpAddr,
}

impl Handshake {
    #[cfg(feature = "with-server")]
    pub(crate) fn challenge(counter: u128, client_ip: IpAddr) -> anyhow::Result<Self> {
        use anyhow::Context;
        let mut nonce = [0u8; NONCE_SIZE];
        openssl::rand::rand_bytes(&mut nonce).with_context(|| "Could not generate nonce")?;
        Ok(Self {
            kind: HandshakeKind::Challenge,
            counter,
            nonce,
            client_ip,
        })
    }

    pub(crate) fn with_kind(&self, kind: HandshakeKind) -> Self {
        Self {
            kind,
            ..self.clone()
        }
    }

    pub(crate) fn serialize(&self) -> [u8; PLAINTEXT_SIZE] {
        let mut out = [0u8; PLAINTEXT_SIZE];
        out[0] = match self.kind {
            HandshakeKind::Challenge => CHALLENGE,
            HandshakeKind::Answer => ANSWER,
            HandshakeKind::Accepted => ACCEPTED,
            HandshakeKind::Finished(result) => {
                out[49] = result.into();
                FINISHED
            }
        };
        out[1..17].copy_from_slice(&self.counter.to_be_bytes());
        out[17..33].copy_from_slice(&self.nonce);
        out[33..49].copy_from_slice(&serialize_ip(&self.client_ip));
        out
    }

    pub(crate) fn deserialize(data: &[u8; PLAINTEXT_SIZE]) -> anyhow::Result<Self> {
        let kind = match data[0] {
            CHALLENGE => HandshakeKind::Challenge,
            ANSWER => HandshakeKind::Answer,
            ACCEPTED => HandshakeKind::Accepted,
            FINISHED => HandshakeKind::Finished(data[49].try_into()?),
            other => bail!("Unexpected message type {other:#x}"),
        };
        let mut counter = [0u8; 16];
        counter.copy_from_slice(&data[1..17]);
        let mut nonce = [0u8; NONCE_SIZE];
        nonce.copy_from_slice(&data[17..33]);
        let mut client_ip = [0u8; 16];
        client_ip.copy_from_slice(&data[33..49]);
        Ok(Self {
            kind,
            counter: u128::from_be_bytes(counter),
            nonce,
            client_ip: deserialize_ip(client_ip),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_roundtrip_of_every_kind() {
        let challenge = Handshake::challenge(u128::MAX - 1, "192.0.2.1".parse().unwrap()).unwrap();
        for kind in [
            HandshakeKind::Challenge,
            HandshakeKind::Answer,
            HandshakeKind::Accepted,
            HandshakeKind::Finished(CommandResult::Succeeded),
            HandshakeKind::Finished(CommandResult::NoResult),
        ] {
            let message = challenge.with_kind(kind);
            assert_eq!(Handshake::deserialize(&message.serialize()).unwrap(), message);
        }
    }

    #[test]
    fn test_nonces_are_unique() {
        let ip = "::1".parse().unwrap();
        assert_ne!(
            Handshake::challenge(1, ip).unwrap().nonce,
            Handshake::challenge(1, ip).unwrap().nonce
        );
    }

    #[test]
    fn test_request_is_not_a_handshake_message() {
        let mut data = [0u8; PLAINTEXT_SIZE];
        data[0] = crate::common::protocol::PROTOCOL_VERSION;
        assert!(Handshake::deserialize(&data).is_err());
    }
}
