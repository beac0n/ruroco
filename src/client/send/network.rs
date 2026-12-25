use crate::client::send::core::{SendOutcome, Sender};
use crate::common::command_result::CommandResult;
use crate::common::data_parser::DataParser;
use crate::common::protocol::handshake::{Handshake, HandshakeKind};
use crate::common::protocol::{MSG_SIZE, PLAINTEXT_SIZE};
use crate::common::{info, normalize_ip};
use anyhow::{bail, Context};
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

const REPLY_TIMEOUTS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];
const RESULT_INTERVAL: Duration = Duration::from_millis(250);
const RESULT_TIMEOUT: Duration = Duration::from_secs(10);

impl Sender {
    pub(super) fn get_destination_ips(&self) -> anyhow::Result<Vec<SocketAddr>> {
        let address = &self.cmd.address;

        let destination_ips: Vec<SocketAddr> = self
            .cmd
            .address
            .to_socket_addrs()
            .with_context(|| format!("Could not resolve hostname for {}", self.cmd.address))?
            .collect();

        let destination_ipv4s: Vec<&SocketAddr> =
            destination_ips.iter().filter(|a| a.is_ipv4()).collect();

        let destination_ipv6s: Vec<&SocketAddr> =
            destination_ips.iter().filter(|a| a.is_ipv6()).collect();

        // Neither or both of --ipv4/--ipv6 given means "no preference": send to whatever resolves.
        let use_ip_undef = self.cmd.ipv4 == self.cmd.ipv6;
        Ok(match (destination_ipv4s.first(), destination_ipv6s.first()) {
            // ipv4 or ipv6 where not defined or where both defined
            (Some(ipv4), Some(ipv6)) if use_ip_undef => vec![**ipv4, **ipv6],
            (Some(ipv4), None) if use_ip_undef => vec![**ipv4],
            (None, Some(ipv6)) if use_ip_undef => vec![**ipv6],
            // ipv4 xor ipv6 where defined
            (_, Some(ipv6)) if self.cmd.ipv6 => vec![**ipv6],
            (Some(ipv4), _) if self.cmd.ipv4 => vec![**ipv4],
            (_, None) if self.cmd.ipv6 => {
                bail!("Could not find any IPv6 address for {address}")
            }
            (None, _) if self.cmd.ipv4 => {
                bail!("Could not find any IPv4 address for {address}")
            }
            // could not find any address
            _ => bail!("Could not find any IPv4 or IPv6 address for {address}"),
        })
    }

    pub(super) fn request_challenge(
        &mut self,
        addr: SocketAddr,
    ) -> anyhow::Result<(UdpSocket, Handshake)> {
        let bind_address = if addr.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        info(format!("Connecting to {addr}..."));
        let socket = UdpSocket::bind(bind_address).with_context(|| Self::socket_ctx(addr))?;
        socket.connect(addr).with_context(|| Self::socket_ctx(addr))?;

        for timeout in REPLY_TIMEOUTS {
            // A new counter for every attempt: the server may have seen the previous one.
            self.counter.inc()?;
            let request = self.get_data_to_encrypt(addr.ip())?;
            self.send_packet(&socket, &request)?;
            if let Some(challenge) = self.receive(&socket, timeout, |message| {
                message.kind == HandshakeKind::Challenge && message.counter == self.counter.count()
            })? {
                return Ok((socket, challenge));
            }
        }
        bail!(
            "no reply. Check the address, the key, the server's firewall and its log. Servers \
             older than 0.16.0 never reply"
        )
    }

    pub(super) fn answer_challenge(
        &self,
        socket: &UdpSocket,
        challenge: &Handshake,
    ) -> anyhow::Result<SendOutcome> {
        let own_ip = socket.local_addr().with_context(|| "Could not get own address")?.ip();
        self.answer_challenge_as(own_ip, socket, challenge)
    }

    pub(super) fn answer_challenge_as(
        &self,
        own_ip: IpAddr,
        socket: &UdpSocket,
        challenge: &Handshake,
    ) -> anyhow::Result<SendOutcome> {
        info(format!("Server answered, it sees you as {}", challenge.client_ip));
        if self.src_ip.is_none() {
            check_not_relayed(own_ip, challenge.client_ip)?;
        }
        let answer = challenge.with_kind(HandshakeKind::Answer).serialize();
        for timeout in REPLY_TIMEOUTS {
            self.send_packet(socket, &answer)?;
            let reply = self.receive(socket, timeout, |message| {
                *message == challenge.with_kind(message.kind)
                    && matches!(message.kind, HandshakeKind::Accepted | HandshakeKind::Finished(_))
            })?;
            match reply.map(|message| message.kind) {
                Some(HandshakeKind::Finished(result)) => return self.outcome(result),
                Some(_) => {
                    info(format!("Server accepted command {}", self.cmd.command));
                    return self
                        .wait_for_result(socket, challenge, &answer)
                        .with_context(|| "The server accepted the command");
                }
                None => {}
            }
        }
        bail!(
            "The server answered, but did not confirm command {}. It may have been executed",
            self.cmd.command
        )
    }

    fn wait_for_result(
        &self,
        socket: &UdpSocket,
        challenge: &Handshake,
        answer: &[u8; PLAINTEXT_SIZE],
    ) -> anyhow::Result<SendOutcome> {
        let deadline = Instant::now() + RESULT_TIMEOUT;
        while Instant::now() < deadline {
            let reply = self.receive(socket, RESULT_INTERVAL, |message| {
                *message == challenge.with_kind(message.kind)
                    && matches!(message.kind, HandshakeKind::Finished(_))
            })?;
            if let Some(HandshakeKind::Finished(result)) = reply.map(|message| message.kind) {
                return self.outcome(result);
            }
            self.send_packet(socket, answer)?;
        }
        info(format!(
            "No result after {RESULT_TIMEOUT:?}, command {} may still be running",
            self.cmd.command
        ));
        Ok(SendOutcome::StillRunning)
    }

    fn outcome(&self, result: CommandResult) -> anyhow::Result<SendOutcome> {
        match result {
            CommandResult::Succeeded => {
                info(format!("Command {} was successful", self.cmd.command));
                Ok(SendOutcome::Succeeded)
            }
            other => bail!("Command {}: {other}. See the log on the server", self.cmd.command),
        }
    }

    fn send_packet(
        &self,
        socket: &UdpSocket,
        plaintext: &[u8; PLAINTEXT_SIZE],
    ) -> anyhow::Result<()> {
        let packet = self.data_parser.encode(plaintext)?;
        socket.send(&packet).with_context(|| "Could not send data")?;
        Ok(())
    }

    /// Everything but the expected message is ignored: anybody can send packets to this socket.
    fn receive(
        &self,
        socket: &UdpSocket,
        timeout: Duration,
        is_expected: impl Fn(&Handshake) -> bool,
    ) -> anyhow::Result<Option<Handshake>> {
        let deadline = Instant::now() + timeout;
        let mut buffer = [0u8; MSG_SIZE + 1];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            socket
                .set_read_timeout(Some(remaining))
                .with_context(|| "Could not set read timeout")?;
            match socket.recv(&mut buffer) {
                Ok(MSG_SIZE) => {
                    if let Some(message) = self.decode(&buffer).filter(&is_expected) {
                        return Ok(Some(message));
                    }
                }
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e).with_context(|| "Could not receive reply"),
            }
        }
    }

    fn decode(&self, buffer: &[u8]) -> Option<Handshake> {
        let (key_id, ciphertext) = DataParser::decode(buffer.first_chunk()?).ok()?;
        if *key_id != self.data_parser.crypto_handler.id {
            return None;
        }
        let plaintext = self.data_parser.crypto_handler.decrypt(ciphertext).ok()?;
        Handshake::deserialize(&plaintext).ok()
    }

    pub(super) fn socket_ctx<E: std::fmt::Debug>(val: E) -> String {
        format!("Could not connect to {val:?}")
    }
}

/// A public IPv6 address normally reaches the server unchanged, unlike an IPv4 address behind NAT.
fn check_not_relayed(own_ip: IpAddr, seen_ip: IpAddr) -> anyhow::Result<()> {
    match normalize_ip(own_ip) {
        IpAddr::V6(own) if own.segments()[0] & 0xe000 == 0x2000 && seen_ip != own => bail!(
            "The server sees {seen_ip}, but this device uses {own}, so the command was not \
             executed. Somebody may be relaying your packets, or your network translates IPv6 \
             addresses. Use --ip to set the address yourself"
        ),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::check_not_relayed;

    fn is_allowed(own: &str, seen: &str) -> bool {
        check_not_relayed(own.parse().unwrap(), seen.parse().unwrap()).is_ok()
    }

    #[test]
    fn test_another_address_than_our_public_ipv6_address_is_rejected() {
        assert!(is_allowed("2a02:8071::1", "2a02:8071::1"));
        assert!(!is_allowed("2a02:8071::1", "2a02:8071::2"));
        assert!(!is_allowed("2a02:8071::1", "203.0.113.7"));
    }

    #[test]
    fn test_addresses_behind_nat_are_not_compared() {
        for own in [
            "192.168.178.24",
            "::ffff:192.168.178.24",
            "fd00::1",
            "fe80::1",
            "::1",
        ] {
            assert!(is_allowed(own, "203.0.113.7"), "{own}");
        }
    }
}
