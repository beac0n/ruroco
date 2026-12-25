//! This module is responsible for sending data to the server and for generating key file

use crate::client::config::{CliClient, CommandsClient};
use crate::client::counter::Counter;
use crate::client::gen::Generator;
use crate::client::lock::ClientLock;
use crate::client::send::Sender;
use crate::client::update::Updater;
use crate::client::wizard::Wizard;
use crate::common::{info, now_nanos};

/// data structures for using CLI arguments for the client binary
pub mod config;
pub mod counter;
pub mod gen;
pub(crate) mod lock;
pub mod send;
pub(crate) mod update;
pub(crate) mod util;
mod wizard;

pub fn run_client(client: CliClient) -> anyhow::Result<()> {
    let conf_dir = config::get_conf_dir()?;
    let _lock = ClientLock::acquire(conf_dir.join("client.lock"))?;

    match client.command {
        CommandsClient::Gen(_) => {
            Generator::create()?.gen()?;
            Ok(())
        }
        CommandsClient::Send(send_command) => Sender::create(send_command)?.send().map(|_| ()),
        CommandsClient::Update(update_command) => Updater::create(
            update_command.force,
            update_command.version,
            update_command.bin_path,
            update_command.server,
        )?
        .update(),
        CommandsClient::Wizard(_) => Wizard::create().run(),
        CommandsClient::Reseed(_) => {
            Counter::reseed(Sender::get_counter_path()?, now_nanos()?)?;
            info("Counter reseeded");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::client::config::CliClient;
    use crate::client::gen::Generator;
    use crate::client::run_client;
    use crate::client::send::fake_server::{FakeServer, Step};
    use crate::common::command_result::CommandResult;
    use clap::Parser;
    use tempfile::TempDir;

    fn set_test_conf_dir() -> TempDir {
        let dir = tempfile::tempdir().expect("failed to create temp dir");
        std::env::set_var("RUROCO_CONF_DIR", dir.path());
        dir
    }

    #[test]
    fn test_gen() {
        let _conf_dir = set_test_conf_dir();
        let result = run_client(CliClient::parse_from(vec!["ruroco", "gen"]));
        assert!(result.is_ok());
    }

    #[test]
    fn test_reseed() {
        let _conf_dir = set_test_conf_dir();
        let result = run_client(CliClient::parse_from(vec!["ruroco", "reseed"]));
        assert!(result.is_ok());
    }

    #[test_with::env(TEST_ONLINE)]
    #[test]
    fn test_update() {
        let _conf_dir = set_test_conf_dir();
        let bin_dir = tempfile::tempdir().expect("failed to create temp dir");
        let bin_path = bin_dir.path().to_str().expect("temp dir not valid utf8");
        let result = run_client(CliClient::parse_from(vec![
            "ruroco",
            "update",
            "--version",
            "v0.15.1",
            "--bin-path",
            bin_path,
        ]));

        assert!(result.is_ok(), "{result:?}");
    }

    fn write_key_file(conf_dir: &TempDir) -> (String, std::path::PathBuf) {
        let key = Generator::create().unwrap().gen().unwrap();
        let key_path = conf_dir.path().join("test.key");
        std::fs::write(&key_path, &key).unwrap();
        (key, key_path)
    }

    #[test]
    fn test_send() {
        let conf_dir = set_test_conf_dir();
        let (key, key_path) = write_key_file(&conf_dir);
        let server =
            FakeServer::start(&key, &[Step::Reply, Step::Finish(CommandResult::Succeeded)]);

        let result = run_client(CliClient::parse_from(vec![
            "ruroco",
            "send",
            "-a",
            &server.address.to_string(),
            "-k",
            key_path.to_str().unwrap(),
            "-i",
            "192.168.178.123",
        ]));

        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn test_run_client_update_matching_version_skips_network() {
        let _conf_dir = set_test_conf_dir();
        let bin_dir = tempfile::tempdir().unwrap();
        let current_version = format!("v{}", env!("CARGO_PKG_VERSION"));
        let result = run_client(CliClient::parse_from(vec![
            "ruroco",
            "update",
            "--version",
            &current_version,
            "--bin-path",
            bin_dir.path().to_str().unwrap(),
        ]));
        assert!(result.is_ok());
    }
}
