use crate::client::config::{get_conf_dir, SendCommand};
use crate::client::counter::Counter;
use crate::common::client_data::ClientData;
use crate::common::data_parser::DataParser;
use crate::common::logging::error;
use crate::common::protocol::PLAINTEXT_SIZE;
use crate::common::{info, now_nanos, resolve_path};
use anyhow::{bail, Context};
use openssl::version::version;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SendOutcome {
    Succeeded,
    StillRunning,
}

#[derive(Debug)]
pub struct Sender {
    pub(super) cmd: SendCommand,
    pub(super) src_ip: Option<IpAddr>,
    pub(super) data_parser: DataParser,
    pub(super) counter: Counter,
}

impl Sender {
    pub fn create(mut cmd: SendCommand) -> anyhow::Result<Self> {
        cmd.address = Self::ensure_port(cmd.address, crate::common::DEFAULT_PORT)?;
        let src_ip = cmd
            .ip
            .clone()
            .map(|ip| ip.parse().with_context(|| format!("Invalid --ip value {ip:?}")))
            .transpose()?
            .map(Self::validate_src_ip)
            .transpose()?;
        let key: Zeroizing<String> = std::fs::read_to_string(&cmd.key_file)
            .with_context(|| format!("Could not read key file {:?}", cmd.key_file))?
            .into();
        let counter_path = Self::get_counter_path()?;
        info(format!("Loading counter from {counter_path:?} ..."));
        Ok(Self {
            data_parser: DataParser::create(key.trim())?,
            cmd,
            src_ip,
            counter: Counter::create_and_init(counter_path, now_nanos()?)?,
        })
    }

    fn validate_src_ip(ip: IpAddr) -> anyhow::Result<IpAddr> {
        if ip.is_unspecified() {
            bail!(
                "--ip {ip} is the unspecified address. `::` serializes to all-zeros, which the \
                 server reads as \"no source IP sent\", so the strict source check would pass \
                 without checking anything. Omit --ip if that is what you want."
            );
        }
        if ip.is_multicast() {
            bail!("--ip {ip} is a multicast address, which can never be a packet's source");
        }
        Ok(ip)
    }

    /// Normalize the destination address: a complete socket address ("1.2.3.4:80", "[::1]:80")
    /// is kept as-is, a bare IP ("127.0.0.1", "::1") or bare hostname gets the default port
    /// appended, and "host:port" is kept for DNS resolution later. Everything else (non-numeric
    /// port, bracketed IPv6 without port) is rejected here instead of surfacing as a misleading
    /// resolution error.
    fn ensure_port(address: String, default_port: u16) -> anyhow::Result<String> {
        if address.parse::<SocketAddr>().is_ok() {
            return Ok(address);
        }

        if let Ok(ip) = address.parse::<IpAddr>() {
            return Ok(SocketAddr::new(ip, default_port).to_string());
        }

        match address.rsplit_once(':') {
            None if !address.is_empty() => Ok(format!("{address}:{default_port}")),
            Some((host, port)) if !host.is_empty() && !host.contains(':') => port
                .parse::<u16>()
                .map(|_| address.clone())
                .with_context(|| format!("Invalid port {port:?} in address {address:?}")),
            _ => bail!(
                "Invalid address {address:?}, expected \"host\", \"host:port\", \"ip\" or \"ip:port\""
            ),
        }
    }

    pub fn get_counter_path() -> anyhow::Result<PathBuf> {
        Ok(resolve_path(&get_conf_dir()?).join("counter"))
    }

    /// Send data to the server to execute a predefined command
    pub fn send(&mut self) -> anyhow::Result<SendOutcome> {
        info(format!("Connecting to udp://{}, using {} ...", self.cmd.address, version()));
        let destination_addrs = self.get_destination_ips()?;
        info(format!("Found addresses {destination_addrs:?} for {}", self.cmd.address));
        self.send_to_destinations(&destination_addrs)
    }

    /// Tries the destinations in turn until one of them answers.
    fn send_to_destinations(
        &mut self,
        destination_addrs: &[SocketAddr],
    ) -> anyhow::Result<SendOutcome> {
        let mut failures = Vec::new();
        for destination_addr in destination_addrs {
            match self.request_challenge(*destination_addr) {
                Ok((socket, challenge)) => return self.answer_challenge(&socket, &challenge),
                Err(e) => {
                    error(format!("No answer from {destination_addr}: {e:#}"));
                    failures.push(format!("{destination_addr}: {e:#}"));
                }
            }
        }
        bail!("No server answered: {}", failures.join("; "))
    }

    pub(super) fn get_data_to_encrypt(
        &self,
        destination_ip: IpAddr,
    ) -> anyhow::Result<[u8; PLAINTEXT_SIZE]> {
        ClientData::create(
            &self.cmd.command,
            !self.cmd.permissive,
            self.src_ip,
            destination_ip,
            self.counter.count(),
        )?
        .serialize()
    }
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind::DisplayHelp;
    use clap::Parser;

    use crate::client::config::{CliClient, SendCommand};
    use crate::client::gen::Generator;
    use crate::client::send::fake_server::{FakeServer, Step};
    use crate::client::send::{SendOutcome, Sender};
    use crate::common::command_result::CommandResult;
    use std::net::SocketAddr;
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    const IP: &str = "192.168.178.123";
    const FINISH: Step = Step::Finish(CommandResult::Succeeded);

    fn set_test_conf_dir() -> TempDir {
        let dir = tempfile::tempdir().expect("failed to create temp dir");
        std::env::set_var("RUROCO_CONF_DIR", dir.path());
        dir
    }

    /// Writes a freshly generated key to `<dir>/test.key` and returns its path, for tests that
    /// need a `key_file` pointing at a real, valid key.
    fn write_key_file(dir: &Path) -> PathBuf {
        let key = Generator::create().unwrap().gen().unwrap();
        let path = dir.join("test.key");
        std::fs::write(&path, key).unwrap();
        path
    }

    #[test_with::env(TEST_ONLINE)]
    #[test]
    fn test_get_2_destination_ips() {
        let conf_dir = set_test_conf_dir();
        assert_eq!(get_ip_addresses(&conf_dir, "google.com:80").len(), 2);
    }

    #[test_with::env(TEST_ONLINE)]
    #[test]
    fn test_get_ivp6_destination_ips() {
        let conf_dir = set_test_conf_dir();
        assert_eq!(get_ip_addresses(&conf_dir, "ipv6.google.com:80").len(), 1);
    }

    #[test_with::env(TEST_ONLINE)]
    #[test]
    fn test_get_ivp4_destination_ips() {
        let conf_dir = set_test_conf_dir();
        assert_eq!(get_ip_addresses(&conf_dir, "ipv4.google.com:80").len(), 1);
    }

    #[test]
    fn test_send_print_help() {
        let _conf_dir = set_test_conf_dir();
        let result = CliClient::try_parse_from(vec!["ruroco", "send", "--help"]);
        assert_eq!(result.unwrap_err().kind(), DisplayHelp);
    }

    #[test]
    fn test_send_rejects_unusable_src_ips() {
        // `::` is the dangerous one: it serializes to all-zeros, which the server decodes as "no
        // source IP sent", so strict mode would pass without comparing anything. `0.0.0.0` maps to
        // ::ffff:0.0.0.0 instead, so it is merely always-wrong rather than vacuous, but neither is
        // ever a usable source address.
        for ip in ["::", "0.0.0.0", "224.0.0.1", "ff02::1"] {
            let conf_dir = set_test_conf_dir();
            let key_file = write_key_file(conf_dir.path());

            let result = Sender::create(SendCommand {
                key_file,
                ip: Some(ip.to_string()),
                ..Default::default()
            });

            assert!(result.is_err(), "{ip} must be rejected");
        }
    }

    #[test]
    fn test_send_accepts_a_normal_src_ip() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());

        let result = Sender::create(SendCommand {
            key_file,
            ip: Some("192.0.2.1".to_string()),
            ..Default::default()
        });

        assert!(result.is_ok(), "a normal address must still be accepted: {result:?}");
    }

    #[test]
    fn test_send_invalid_ip() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());

        let result = Sender::create(SendCommand {
            key_file,
            ip: Some("not-an-ip".to_string()),
            ..Default::default()
        });

        assert!(result.unwrap_err().to_string().contains("Invalid --ip value"));
    }

    #[test]
    fn test_send_invalid_key() {
        let conf_dir = set_test_conf_dir();
        let key_file = conf_dir.path().join("test.key");
        std::fs::write(&key_file, "DEADBEEF").unwrap();

        let result = Sender::create(SendCommand {
            key_file,
            ip: Some(IP.to_string()),
            ..Default::default()
        });

        assert_eq!(result.unwrap_err().to_string(), "Key too short");
    }

    #[test]
    fn test_send_invalid_key_file_missing() {
        let conf_dir = set_test_conf_dir();

        let result = Sender::create(SendCommand {
            key_file: conf_dir.path().join("does_not_exist.key"),
            ip: Some(IP.to_string()),
            ..Default::default()
        });

        assert!(result.unwrap_err().to_string().contains("Could not read key file"));
    }

    #[test]
    fn test_send_invalid_port_value() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());

        let result = Sender::create(SendCommand {
            address: "127.0.0.1:asd".to_string(),
            key_file,
            ip: Some(IP.to_string()),
            ..Default::default()
        });

        let err = result.unwrap_err().to_string();
        assert!(err.contains("Invalid port"), "unexpected error: {err}");
    }

    #[test]
    fn test_send_unknown_service() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());
        let address = "999.999.999.999:9999".to_string();
        let mut sender = Sender::create(SendCommand {
            address: address.clone(),
            key_file,
            ip: Some(IP.to_string()),
            ..Default::default()
        })
        .unwrap();

        let result = sender.send();
        assert_eq!(
            result.unwrap_err().to_string(),
            format!("Could not resolve hostname for {address}")
        );
    }

    fn sender_with_key() -> (TempDir, Sender, String) {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());
        let key = std::fs::read_to_string(&key_file).unwrap();
        let sender = Sender::create(SendCommand {
            key_file,
            ..Default::default()
        })
        .unwrap();
        (conf_dir, sender, key)
    }

    fn unreachable_address() -> SocketAddr {
        // Sending to the broadcast address without SO_BROADCAST reliably fails.
        "255.255.255.255:1234".parse().unwrap()
    }

    #[test]
    fn test_send_answers_the_challenge() {
        let (_dir, mut sender, key) = sender_with_key();
        let server = FakeServer::start(&key, &[Step::Reply, FINISH]);

        sender.send_to_destinations(&[server.address]).unwrap();

        let counters = server.finish();
        assert_eq!(counters, vec![sender.counter.count(); 2]);
    }

    #[test]
    fn test_send_waits_for_the_result() {
        let (_dir, mut sender, key) = sender_with_key();
        let script = [Step::Reply, Step::Reply, Step::Ignore, Step::Reply, FINISH];
        let server = FakeServer::start(&key, &script);

        let outcome = sender.send_to_destinations(&[server.address]).unwrap();

        assert_eq!(outcome, SendOutcome::Succeeded);
        assert_eq!(server.finish(), vec![sender.counter.count(); script.len()]);
    }

    #[test]
    fn test_send_fails_if_the_command_failed() {
        for script in [
            &[Step::Reply, Step::Finish(CommandResult::Failed)][..],
            &[
                Step::Reply,
                Step::Reply,
                Step::Finish(CommandResult::Failed),
            ],
        ] {
            let (_dir, mut sender, key) = sender_with_key();
            let server = FakeServer::start(&key, script);

            let error = sender.send_to_destinations(&[server.address]).unwrap_err();

            assert!(format!("{error:#}").contains("the command failed"), "{error:#}");
        }
    }

    #[test]
    fn test_send_stops_waiting_for_a_long_running_command() {
        let (_dir, mut sender, key) = sender_with_key();
        let server = FakeServer::start(&key, &[Step::Reply; 60]);

        let outcome = sender.send_to_destinations(&[server.address]).unwrap();

        assert_eq!(outcome, SendOutcome::StillRunning);
    }

    #[test]
    fn test_relayed_challenge_is_not_answered() {
        let (_dir, mut sender, key) = sender_with_key();
        let server = FakeServer::start(&key, &[Step::Reply, FINISH]);
        let (socket, challenge) = sender.request_challenge(server.address).unwrap();

        let own_ip = "2a02:8071::1".parse().unwrap();
        let error = sender.answer_challenge_as(own_ip, &socket, &challenge).unwrap_err();

        assert!(error.to_string().contains("was not executed"), "unexpected error: {error}");
        assert_eq!(server.finish().len(), 1, "the server must not get an answer");
    }

    #[test]
    fn test_challenge_with_another_address_is_answered_if_the_ip_was_given() {
        let (_dir, mut sender, key) = sender_with_key();
        sender.src_ip = Some(IP.parse().unwrap());
        let server = FakeServer::start(&key, &[Step::Reply, FINISH]);
        let (socket, challenge) = sender.request_challenge(server.address).unwrap();

        let own_ip = "2a02:8071::1".parse().unwrap();
        let outcome = sender.answer_challenge_as(own_ip, &socket, &challenge).unwrap();

        assert_eq!(outcome, SendOutcome::Succeeded);
    }

    #[test]
    fn test_send_works_for_ipv6_and_long_commands() {
        let (_dir, mut sender, key) = sender_with_key();
        sender.cmd.command = "#".repeat(6000);
        let server = FakeServer::start(&key, &[Step::Reply, FINISH]);
        let mapped = format!("[::ffff:127.0.0.1]:{}", server.address.port()).parse().unwrap();

        sender.send_to_destinations(&[mapped]).unwrap();
    }

    #[test]
    fn test_lost_packets_are_repeated() {
        let (_dir, mut sender, key) = sender_with_key();
        let server = FakeServer::start(&key, &[Step::Ignore, Step::Reply, Step::Ignore, FINISH]);

        sender.send_to_destinations(&[server.address]).unwrap();

        let counters = server.finish();
        let first = counters[0];
        assert_eq!(counters, vec![first, first + 1, first + 1, first + 1]);
    }

    #[test]
    fn test_unexpected_replies_are_ignored() {
        let (_dir, mut sender, key) = sender_with_key();
        let server = FakeServer::start(&key, &[Step::Garbage, Step::Garbage]);

        let error = sender.send_to_destinations(&[server.address]).unwrap_err().to_string();

        assert!(error.contains("No server answered"), "unexpected error: {error}");
    }

    #[test]
    fn test_next_destination_is_tried_if_the_first_does_not_answer() {
        let (_dir, mut sender, key) = sender_with_key();
        let server = FakeServer::start(&key, &[Step::Reply, FINISH]);

        sender.send_to_destinations(&[unreachable_address(), server.address]).unwrap();
    }

    #[test]
    fn test_unconfirmed_command_is_not_sent_to_the_next_destination() {
        let (_dir, mut sender, key) = sender_with_key();
        let first = FakeServer::start(&key, &[Step::Reply, Step::Ignore, Step::Ignore]);
        let second = FakeServer::start(&key, &[Step::Reply, FINISH]);

        let destinations = [first.address, second.address];
        let error = sender.send_to_destinations(&destinations).unwrap_err().to_string();

        assert!(error.contains("may have been executed"), "unexpected error: {error}");
        assert!(second.finish().is_empty());
    }

    #[test]
    fn test_send_fails_when_all_destinations_fail() {
        let (_dir, mut sender, _key) = sender_with_key();
        let destinations = [unreachable_address(), unreachable_address()];

        let error = sender.send_to_destinations(&destinations).unwrap_err().to_string();

        assert!(error.contains("No server answered"), "unexpected error: {error}");
    }

    fn get_ip_addresses(conf_dir: &TempDir, host: &str) -> Vec<SocketAddr> {
        let key_file = write_key_file(conf_dir.path());
        let sender = Sender::create(SendCommand {
            address: host.to_string(),
            key_file,
            ip: Some(IP.to_string()),
            ..Default::default()
        });

        sender.unwrap().get_destination_ips().unwrap()
    }

    #[test]
    fn test_get_destination_ips_ipv4_only_flag() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());
        let sender = Sender::create(SendCommand {
            address: "google.com:80".to_string(),
            key_file,
            ip: Some(IP.to_string()),
            ipv4: true,
            ipv6: false,
            ..Default::default()
        })
        .unwrap();

        let ips = sender.get_destination_ips().unwrap();
        assert!(ips.iter().all(|ip| ip.is_ipv4()));
    }

    #[test]
    fn test_get_destination_ips_ipv6_only_flag() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());
        let sender = Sender::create(SendCommand {
            address: "google.com:80".to_string(),
            key_file,
            ip: Some(IP.to_string()),
            ipv4: false,
            ipv6: true,
            ..Default::default()
        })
        .unwrap();

        let ips = sender.get_destination_ips().unwrap();
        assert!(ips.iter().all(|ip| ip.is_ipv6()));
    }

    #[test]
    fn test_get_destination_ips_ipv4_flag_no_ipv4_available() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());
        let sender = Sender::create(SendCommand {
            address: "ipv6.google.com:80".to_string(),
            key_file,
            ip: Some(IP.to_string()),
            ipv4: true,
            ipv6: false,
            ..Default::default()
        })
        .unwrap();

        let result = sender.get_destination_ips();
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Could not find any IPv4"));
    }

    #[test]
    fn test_get_destination_ips_ipv6_flag_no_ipv6_available() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());
        let sender = Sender::create(SendCommand {
            address: "ipv4.google.com:80".to_string(),
            key_file,
            ip: Some(IP.to_string()),
            ipv4: false,
            ipv6: true,
            ..Default::default()
        })
        .unwrap();

        let result = sender.get_destination_ips();
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Could not find any IPv6"));
    }

    #[test]
    fn test_get_counter_path() {
        let _conf_dir = set_test_conf_dir();
        let path = Sender::get_counter_path().unwrap();
        assert!(path.to_str().unwrap().ends_with("counter"));
    }

    #[test]
    fn test_ensure_port_ipv6_without_port() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());
        let sender = Sender::create(SendCommand {
            address: "::1".to_string(),
            key_file,
            ip: Some(IP.to_string()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(sender.cmd.address, "[::1]:80");
    }

    #[test]
    fn test_ensure_port_bracketed_ipv6_without_port_is_rejected() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());
        let result = Sender::create(SendCommand {
            address: "[::1]".to_string(),
            key_file,
            ip: Some(IP.to_string()),
            ..Default::default()
        });
        let err = result.unwrap_err().to_string();
        assert!(err.contains("Invalid address"), "unexpected error: {err}");
    }

    #[test]
    fn test_ensure_port_hostname_without_port() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());
        let sender = Sender::create(SendCommand {
            address: "schempp.dev".to_string(),
            key_file,
            ip: Some(IP.to_string()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(sender.cmd.address, "schempp.dev:80");
    }

    #[test]
    fn test_ensure_port_ipv4_without_port() {
        let conf_dir = set_test_conf_dir();
        let key_file = write_key_file(conf_dir.path());
        let sender = Sender::create(SendCommand {
            address: "127.0.0.1".to_string(),
            key_file,
            ip: Some(IP.to_string()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(sender.cmd.address, "127.0.0.1:80");
    }
}
