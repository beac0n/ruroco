//! Test-only server that answers according to a script, one step per received packet.
#![allow(clippy::unwrap_used)]

use crate::common::client_data::ClientData;
use crate::common::command_result::CommandResult;
use crate::common::data_parser::DataParser;
use crate::common::protocol::handshake::{Handshake, HandshakeKind};
use crate::common::protocol::{ANSWER, MSG_SIZE};
use std::net::{SocketAddr, UdpSocket};
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(crate) enum Step {
    Ignore,
    Garbage,
    /// The challenge or, to an answer, "accepted".
    Reply,
    Finish(CommandResult),
}

pub(crate) struct FakeServer {
    pub(crate) address: SocketAddr,
    counters: JoinHandle<Vec<u128>>,
}

impl FakeServer {
    pub(crate) fn start(key: &str, script: &[Step]) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let address = socket.local_addr().unwrap();
        let (key, script) = (key.to_string(), script.to_vec());
        let counters = std::thread::spawn(move || run(&socket, &key, &script));
        Self { address, counters }
    }

    /// The counters of all received packets, in order.
    pub(crate) fn finish(self) -> Vec<u128> {
        self.counters.join().unwrap()
    }
}

fn run(socket: &UdpSocket, key: &str, script: &[Step]) -> Vec<u128> {
    let parser = DataParser::create(key).unwrap();
    let mut counters = Vec::new();
    for step in script {
        let mut buffer = [0u8; MSG_SIZE];
        let Ok((_, client)) = socket.recv_from(&mut buffer) else {
            break;
        };
        let (_, ciphertext) = DataParser::decode(&buffer).unwrap();
        let plaintext = parser.crypto_handler.decrypt(ciphertext).unwrap();
        let reply = if plaintext[0] == ANSWER {
            let kind = match step {
                Step::Finish(result) => HandshakeKind::Finished(*result),
                _ => HandshakeKind::Accepted,
            };
            Handshake::deserialize(&plaintext).unwrap().with_kind(kind)
        } else {
            let counter = ClientData::deserialize(plaintext).unwrap().counter;
            Handshake::challenge(counter, client.ip()).unwrap()
        };
        counters.push(reply.counter);
        match step {
            Step::Ignore => {}
            Step::Garbage => {
                let mut old = reply;
                old.counter -= 1;
                socket.send_to(&[1u8; MSG_SIZE], client).unwrap();
                socket.send_to(&[1u8; 10], client).unwrap();
                socket.send_to(&parser.encode(&old.serialize()).unwrap(), client).unwrap();
            }
            Step::Reply | Step::Finish(_) => {
                socket.send_to(&parser.encode(&reply.serialize()).unwrap(), client).unwrap();
            }
        }
    }
    counters
}
