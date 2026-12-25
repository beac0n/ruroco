use crate::client::gen::Generator;
use crate::common::client_data::ClientData;
use crate::common::command_result::CommandResult;
use crate::common::data_parser::DataParser;
use crate::common::now_nanos;
use crate::common::protocol::handshake::{Handshake, HandshakeKind};
use crate::common::protocol::{MSG_SIZE, PLAINTEXT_SIZE};
use crate::server::config::ConfigServer;
use crate::server::Server;
use std::io::Write;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant};

struct TestSetup {
    _dir: tempfile::TempDir,
    server: Server,
    parser: DataParser,
    commander: UnixListener,
    client: UdpSocket,
}

impl TestSetup {
    fn create() -> Self {
        Self::create_with(ConfigServer::default(), "127.0.0.1:0", "127.0.0.1")
    }

    fn create_with(config: ConfigServer, bind: &str, server_ip: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let key = Generator::create().unwrap().gen().unwrap();
        std::fs::write(dir.path().join("test.key"), &key).unwrap();
        let config = ConfigServer {
            config_dir: dir.path().to_path_buf(),
            ips: vec![server_ip.parse().unwrap()],
            ..config
        };
        let server = Server::create(config, Some(bind.to_string())).unwrap();
        server.socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let commander = UnixListener::bind(&server.socket_path).unwrap();
        commander.set_nonblocking(true).unwrap();
        let port = server.socket.local_addr().unwrap().port();
        let client = connected_socket(SocketAddr::new(server_ip.parse().unwrap(), port));
        Self {
            _dir: dir,
            server,
            parser: DataParser::create(&key).unwrap(),
            commander,
            client,
        }
    }

    fn server_addr(&self) -> SocketAddr {
        self.client.peer_addr().unwrap()
    }

    fn request(&self, counter: u128) -> [u8; MSG_SIZE] {
        let data =
            ClientData::create("default", true, None, self.server_addr().ip(), counter).unwrap();
        self.parser.encode(&data.serialize().unwrap()).unwrap()
    }

    fn answer(&self, challenge: &Handshake) -> [u8; MSG_SIZE] {
        self.parser.encode(&challenge.with_kind(HandshakeKind::Answer).serialize()).unwrap()
    }

    fn deliver(&mut self, from: &UdpSocket, packet: &[u8]) -> anyhow::Result<()> {
        from.send(packet).unwrap();
        self.server.receive_one()
    }

    fn receive(&self, socket: &UdpSocket) -> Option<Handshake> {
        let mut buffer = [0u8; MSG_SIZE];
        socket.recv(&mut buffer).ok()?;
        let (_, ciphertext) = DataParser::decode(&buffer).unwrap();
        let plaintext: [u8; PLAINTEXT_SIZE] =
            self.parser.crypto_handler.decrypt(ciphertext).unwrap();
        Some(Handshake::deserialize(&plaintext).unwrap())
    }

    fn challenge(&mut self, counter: u128) -> Handshake {
        let client = self.client.try_clone().unwrap();
        self.deliver(&client, &self.request(counter)).unwrap();
        self.receive(&client).unwrap()
    }

    fn executed_commands(&self) -> usize {
        std::iter::from_fn(|| self.commander.accept().ok()).count()
    }
}

fn connected_socket(server: SocketAddr) -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.connect(server).unwrap();
    socket.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    socket
}

#[test]
fn test_command_runs_only_after_the_answer() {
    let mut setup = TestSetup::create();
    let client = setup.client.try_clone().unwrap();
    let counter = now_nanos().unwrap();

    let challenge = setup.challenge(counter);
    assert_eq!(challenge.kind, HandshakeKind::Challenge);
    assert_eq!(challenge.counter, counter);
    assert_eq!(challenge.client_ip, IpAddr::from([127, 0, 0, 1]));
    assert_eq!(setup.executed_commands(), 0);

    setup.deliver(&client, &setup.answer(&challenge)).unwrap();
    assert_eq!(setup.receive(&client).unwrap(), challenge.with_kind(HandshakeKind::Accepted));
    assert_eq!(setup.executed_commands(), 1);
}

#[test]
fn test_repeated_answer_is_confirmed_again_but_not_executed_again() {
    let mut setup = TestSetup::create();
    let client = setup.client.try_clone().unwrap();
    let challenge = setup.challenge(now_nanos().unwrap());
    let answer = setup.answer(&challenge);

    for _ in 0..3 {
        setup.deliver(&client, &answer).unwrap();
        assert_eq!(setup.receive(&client).unwrap().kind, HandshakeKind::Accepted);
    }
    assert_eq!(setup.executed_commands(), 1);
}

#[test]
fn test_captured_request_sent_by_somebody_else_does_not_run_the_command() {
    let mut setup = TestSetup::create();
    let client = setup.client.try_clone().unwrap();
    let attacker = connected_socket(setup.server_addr());

    setup.deliver(&attacker, &setup.request(now_nanos().unwrap())).unwrap();
    let challenge = setup.receive(&attacker).unwrap();
    // Even if the attacker gets the real client to answer, the answer comes from the wrong address.
    let answer = setup.answer(&challenge);
    let error = setup.deliver(&client, &answer).unwrap_err().to_string();

    assert!(error.contains("but answered by"), "unexpected error: {error}");
    assert_eq!(setup.executed_commands(), 0);
}

#[test]
fn test_captured_answer_sent_by_somebody_else_does_not_run_the_command() {
    let mut setup = TestSetup::create();
    let attacker = connected_socket(setup.server_addr());
    let challenge = setup.challenge(now_nanos().unwrap());

    let answer = setup.answer(&challenge);

    assert!(setup.deliver(&attacker, &answer).is_err());
    assert_eq!(setup.executed_commands(), 0);
}

#[test]
fn test_answer_to_another_challenge_is_rejected() {
    let mut setup = TestSetup::create();
    let client = setup.client.try_clone().unwrap();
    let counter = now_nanos().unwrap();
    let old = setup.challenge(counter);
    setup.challenge(counter + 1);

    let answer = setup.answer(&old);
    let error = setup.deliver(&client, &answer).unwrap_err().to_string();

    assert!(error.contains("Wrong answer"), "unexpected error: {error}");
    assert_eq!(setup.executed_commands(), 0);
}

#[test]
fn test_late_answer_is_rejected() {
    let mut setup = TestSetup::create();
    let client = setup.client.try_clone().unwrap();
    let challenge = setup.challenge(now_nanos().unwrap());
    for pending in setup.server.pending.values_mut() {
        pending.created = Instant::now() - super::HANDSHAKE_TIMEOUT;
    }

    let answer = setup.answer(&challenge);
    let error = setup.deliver(&client, &answer).unwrap_err().to_string();

    assert!(error.contains("No open challenge"), "unexpected error: {error}");
    assert_eq!(setup.executed_commands(), 0);
}

#[test]
fn test_invalid_packets_get_no_reply() {
    let mut setup = TestSetup::create_with(
        ConfigServer {
            max_requests_per_second: 100,
            ..Default::default()
        },
        "127.0.0.1:0",
        "127.0.0.1",
    );
    let stranger = connected_socket(setup.server_addr());
    let captured = setup.request(now_nanos().unwrap());
    let client = setup.client.try_clone().unwrap();
    setup.deliver(&client, &captured).unwrap();
    let mut wrong_tag = captured;
    wrong_tag[MSG_SIZE - 1] ^= 1;
    let other_key = TestSetup::create().request(now_nanos().unwrap());

    for packet in [
        &captured[..],
        &wrong_tag,
        &other_key,
        &[0u8; MSG_SIZE],
        &[1u8; 10],
    ] {
        assert!(setup.deliver(&stranger, packet).is_err());
        assert_eq!(setup.receive(&stranger), None);
    }
}

#[test]
fn test_answer_is_not_rate_limited() {
    let mut setup = TestSetup::create_with(
        ConfigServer {
            max_requests_per_second: 1,
            ..Default::default()
        },
        "127.0.0.1:0",
        "127.0.0.1",
    );
    let client = setup.client.try_clone().unwrap();
    let challenge = setup.challenge(now_nanos().unwrap());

    setup.deliver(&client, &setup.answer(&challenge)).unwrap();

    assert_eq!(setup.executed_commands(), 1);
}

fn ask_for_result(setup: &mut TestSetup, answer: &[u8]) -> HandshakeKind {
    let client = setup.client.try_clone().unwrap();
    setup.deliver(&client, answer).unwrap();
    setup.receive(&client).unwrap().kind
}

#[test]
fn test_result_is_reported_once_the_commander_has_one() {
    let mut setup = TestSetup::create();
    let challenge = setup.challenge(now_nanos().unwrap());
    let answer = setup.answer(&challenge);

    assert_eq!(ask_for_result(&mut setup, &answer), HandshakeKind::Accepted);
    let (mut commander, _) = setup.commander.accept().unwrap();
    assert_eq!(ask_for_result(&mut setup, &answer), HandshakeKind::Accepted);
    commander.write_all(&[CommandResult::Failed.into()]).unwrap();
    drop(commander);

    for _ in 0..2 {
        let kind = ask_for_result(&mut setup, &answer);
        assert_eq!(kind, HandshakeKind::Finished(CommandResult::Failed));
    }
    assert_eq!(setup.executed_commands(), 0, "the command must not be started again");
}

#[test]
fn test_result_is_still_available_after_the_challenge_expired() {
    let mut setup = TestSetup::create();
    let challenge = setup.challenge(now_nanos().unwrap());
    let answer = setup.answer(&challenge);
    ask_for_result(&mut setup, &answer);
    for pending in setup.server.pending.values_mut() {
        pending.created = Instant::now() - super::HANDSHAKE_TIMEOUT;
    }

    assert_eq!(ask_for_result(&mut setup, &answer), HandshakeKind::Accepted);
    assert_eq!(setup.executed_commands(), 1);
}

#[test]
fn test_commander_that_ends_without_or_with_a_wrong_result() {
    for bytes in [&[][..], &[99]] {
        let mut setup = TestSetup::create();
        let challenge = setup.challenge(now_nanos().unwrap());
        let answer = setup.answer(&challenge);
        ask_for_result(&mut setup, &answer);
        let (mut commander, _) = setup.commander.accept().unwrap();
        commander.write_all(bytes).unwrap();
        drop(commander);

        let kind = ask_for_result(&mut setup, &answer);
        assert_eq!(kind, HandshakeKind::Finished(CommandResult::NoResult));
    }
}

#[test]
fn test_unreachable_commander_is_reported_and_logged() {
    let mut setup = TestSetup::create();
    let client = setup.client.try_clone().unwrap();
    let challenge = setup.challenge(now_nanos().unwrap());
    std::fs::remove_file(&setup.server.socket_path).unwrap();

    let answer = setup.answer(&challenge);

    assert!(setup.deliver(&client, &answer).is_err());
    assert_eq!(
        setup.receive(&client).unwrap().kind,
        HandshakeKind::Finished(CommandResult::CommanderUnreachable)
    );
}

#[test]
fn test_reply_comes_from_the_address_the_client_contacted() {
    // A wildcard socket would reply to 127.0.0.1 from 127.0.0.1, which a connected client drops.
    for bind in ["0.0.0.0:0", "[::]:0"] {
        let mut setup = TestSetup::create_with(ConfigServer::default(), bind, "127.0.0.2");
        assert_eq!(setup.challenge(now_nanos().unwrap()).kind, HandshakeKind::Challenge);
    }
}
