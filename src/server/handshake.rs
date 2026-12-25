use crate::common::command_result::CommandResult;
use crate::common::data_parser::DataParser;
use crate::common::ipc::CommanderData;
use crate::common::logging::info;
use crate::common::normalize_ip;
use crate::common::protocol::handshake::{Handshake, HandshakeKind};
use crate::common::protocol::{KEY_ID_SIZE, PLAINTEXT_SIZE};
use crate::server::socket::send_from;
use crate::server::Server;
use anyhow::{anyhow, bail, Context};
use std::io::{ErrorKind, Read};
use std::net::{IpAddr, SocketAddr};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Longer than the client asks for the result.
const RESULT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
enum Execution {
    NotStarted,
    Running(UnixStream),
    Finished(CommandResult),
}

#[derive(Debug)]
pub(super) struct PendingCommand {
    client: SocketAddr,
    server_ip: IpAddr,
    challenge: Handshake,
    cmd_hash: u64,
    ip: IpAddr,
    created: Instant,
    execution: Execution,
}

impl PendingCommand {
    pub(super) fn create(
        client: SocketAddr,
        counter: u128,
        server_ip: IpAddr,
        cmd_hash: u64,
        ip: IpAddr,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            client,
            server_ip,
            challenge: Handshake::challenge(counter, normalize_ip(client.ip()))?,
            cmd_hash,
            ip,
            created: Instant::now(),
            execution: Execution::NotStarted,
        })
    }

    fn is_active(&self) -> bool {
        let timeout = match self.execution {
            Execution::NotStarted => HANDSHAKE_TIMEOUT,
            Execution::Running(_) | Execution::Finished(_) => RESULT_TIMEOUT,
        };
        self.created.elapsed() < timeout
    }

    fn start(
        &mut self,
        send_to_commander: impl FnOnce(CommanderData) -> anyhow::Result<UnixStream>,
    ) -> anyhow::Result<()> {
        if !matches!(self.execution, Execution::NotStarted) {
            return Ok(());
        }
        let data = CommanderData {
            cmd_hash: self.cmd_hash,
            ip: self.ip,
        };
        match send_to_commander(data).with_context(|| "Could not send data to commander") {
            Ok(stream) => {
                info("Successfully sent data to commander");
                self.execution = Execution::Running(stream);
                Ok(())
            }
            Err(e) => {
                self.execution = Execution::Finished(CommandResult::CommanderUnreachable);
                Err(e)
            }
        }
    }

    fn update_result(&mut self) {
        if let Execution::Running(stream) = &mut self.execution {
            if let Some(result) = read_result(stream) {
                self.execution = Execution::Finished(result);
            }
        }
    }

    fn state(&self) -> HandshakeKind {
        match self.execution {
            Execution::Finished(result) => HandshakeKind::Finished(result),
            Execution::NotStarted | Execution::Running(_) => HandshakeKind::Accepted,
        }
    }
}

impl Server {
    pub(super) fn is_handshake_peer(&self, src: SocketAddr) -> bool {
        self.pending.values().any(|p| p.client == src && p.is_active())
    }

    pub(super) fn send_challenge(
        &mut self,
        key_id: [u8; KEY_ID_SIZE],
        pending: PendingCommand,
    ) -> anyhow::Result<()> {
        let result = self.reply(key_id, &pending, &pending.challenge);
        self.pending.insert(key_id, pending);
        result
    }

    pub(super) fn handle_answer(
        &mut self,
        key_id: [u8; KEY_ID_SIZE],
        plaintext: &[u8; PLAINTEXT_SIZE],
        src: SocketAddr,
    ) -> anyhow::Result<()> {
        let answer = Handshake::deserialize(plaintext)?;
        let pending =
            self.pending.get(&key_id).filter(|p| p.is_active()).ok_or_else(|| {
                anyhow!("No open challenge for key {key_id:X?}, answered by {src}")
            })?;
        if pending.client != src {
            bail!(
                "Challenge for key {key_id:X?} was sent to {}, but answered by {src}",
                pending.client
            );
        }
        if answer != pending.challenge.with_kind(HandshakeKind::Answer) {
            bail!("Wrong answer to the challenge for key {key_id:X?} from {src}");
        }

        let Some(mut pending) = self.pending.remove(&key_id) else {
            bail!("No open challenge for key {key_id:X?}");
        };
        let started = pending.start(|data| self.write_to_socket(data));
        pending.update_result();
        let replied = self.reply(key_id, &pending, &pending.challenge.with_kind(pending.state()));
        self.pending.insert(key_id, pending);
        started.and(replied)
    }

    fn reply(
        &self,
        key_id: [u8; KEY_ID_SIZE],
        pending: &PendingCommand,
        message: &Handshake,
    ) -> anyhow::Result<()> {
        let crypto_handler = self
            .crypto_handlers
            .get(&key_id)
            .ok_or_else(|| anyhow!("Could not find key for id {key_id:X?}"))?;
        let packet = DataParser::encode_with(crypto_handler, &message.serialize())?;
        send_from(&self.socket, &packet, pending.client, pending.server_ip)
            .with_context(|| format!("Could not reply to {}", pending.client))
    }
}

fn read_result(stream: &mut UnixStream) -> Option<CommandResult> {
    let mut buffer = [0u8; 1];
    match stream.read(&mut buffer) {
        Ok(1) => Some(CommandResult::try_from(buffer[0]).unwrap_or(CommandResult::NoResult)),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => None,
        Ok(_) | Err(_) => Some(CommandResult::NoResult),
    }
}

#[cfg(test)]
#[path = "handshake_tests.rs"]
mod tests;
