use crate::client::config::{get_conf_dir, SendCommand};
use crate::client::send::{SendOutcome, Sender};
use crate::common::logging::{error, info};
use crate::ui::app::{ExecuteState, Status, StatusKey};
use crate::ui::colors;
use crate::ui::command_data::CommandData;
use crate::ui::saved_command_list::CommandsList;
use crate::ui::tabs::widgets;
use anyhow::Context;
use eframe::egui;
use std::io::Write;
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::time::Duration;
use tempfile::NamedTempFile;

pub(crate) fn render(
    state: &mut ExecuteState,
    commands_list: &mut CommandsList,
    key: &str,
    ui: &mut egui::Ui,
) {
    state.poll_running();
    if state.running.is_some() {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    let cmds = commands_list.get().to_vec();

    egui::ScrollArea::vertical().show(ui, |ui| {
        let mut to_delete: Option<CommandData> = None;
        let mut to_exec: Option<CommandData> = None;

        for cmd in &cmds {
            let status_color = state.color_for(cmd);
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                if widgets::Widgets::new(ui).icon_button(colors::BLUE, "▶").clicked() {
                    to_exec = Some(cmd.clone());
                }

                // Right-to-left: delete anchored right, name fills middle
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::Widgets::new(ui).icon_button(colors::RED, "🗑").clicked() {
                        to_delete = Some(cmd.clone());
                    }

                    // inner_margin(4.0) adds 8px; buttons outer = 48px → inner = 40px
                    widgets::Widgets::bordered(status_color, 4.0).show(ui, |ui| {
                        ui.set_min_height(40.0);
                        ui.set_max_height(40.0);
                        ui.with_layout(
                            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                            |ui| {
                                ui.add(egui::Label::new(&cmd.name).wrap());
                            },
                        );
                    });
                });
            });

            ui.add_space(4.0);
        }

        if let Some(cmd) = to_delete {
            state.status.remove(&StatusKey::from(&cmd));
            commands_list.remove(&cmd);
        }

        // One at a time: all commands share the counter file.
        if let Some(cmd) = to_exec.filter(|_| state.running.is_none()) {
            exec_command(state, key, cmd);
        }
    });
}

fn exec_command(state: &mut ExecuteState, key: &str, cmd: CommandData) {
    info(format!("Executing command: {}", cmd.name));

    let result = write_key_file(key).and_then(|key_file| {
        let ip = cmd.ip.trim();
        let send_command = SendCommand {
            address: cmd.address.clone(),
            command: cmd.command.clone(),
            permissive: cmd.permissive,
            ip: if ip.is_empty() {
                None
            } else {
                Some(ip.to_string())
            },
            ipv4: cmd.ipv4,
            ipv6: cmd.ipv6,
            key_file: key_file.path().to_path_buf(),
        };

        // key_file (a NamedTempFile) is kept alive until Sender::create has read it, then
        // dropped, which removes it from disk. The key never lives in a SendCommand field.
        Sender::create(send_command)
    });

    match result {
        Ok(sender) => {
            state.set(&cmd, Status::Running);
            state.running = Some((cmd.clone(), send_in_background(sender, cmd.name)));
        }
        Err(e) => {
            error(format!("Error executing command '{}': {e:#}", cmd.name));
            state.set(&cmd, Status::Err);
        }
    }
}

fn send_in_background(mut sender: Sender, name: String) -> Receiver<Status> {
    let (result_sender, receiver) = channel();
    thread::spawn(move || {
        let status = match sender.send() {
            Ok(SendOutcome::Succeeded) => Status::Ok,
            Ok(SendOutcome::StillRunning) => Status::Running,
            Err(e) => {
                error(format!("Error executing command '{name}': {e:#}"));
                Status::Err
            }
        };
        let _ = result_sender.send(status);
    });
    receiver
}

/// Writes `key` to a temporary file (auto-deleted on drop) so it can be passed to `Sender::create`
/// via `key_file`. The GUI holds the key in memory; `SendCommand` only ever accepts one via a file.
///
/// Created inside the conf dir rather than the platform temp dir: on Android there is no writable
/// `/tmp` (the sandboxed app has no `$TMPDIR`, so `NamedTempFile::new()` would resolve to an
/// unwritable `/tmp` and fail every send), whereas `get_conf_dir()` already resolves to a writable,
/// per-platform location (JNI `getFilesDir()` on Android, `$HOME/.config/ruroco` elsewhere).
fn write_key_file(key: &str) -> anyhow::Result<NamedTempFile> {
    let conf_dir = get_conf_dir().with_context(|| "Could not determine conf dir")?;
    let mut file = NamedTempFile::new_in(&conf_dir)
        .with_context(|| format!("Could not create temporary key file in {conf_dir:?}"))?;
    file.write_all(key.trim().as_bytes()).with_context(|| "Could not write temporary key file")?;
    Ok(file)
}

#[cfg(all(test, feature = "with-gui"))]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::ui::app::ExecuteState;
    use crate::ui::colors;
    use crate::ui::saved_command_list::CommandsList;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    fn make_cmd() -> CommandData {
        CommandData {
            address: "127.0.0.1:1234".into(),
            command: "default".into(),
            permissive: false,
            ip: String::new(),
            ipv4: false,
            ipv6: false,
            name: "default@127.0.0.1:1234".into(),
        }
    }

    #[test]
    fn test_render_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = ExecuteState::default();
        let mut commands_list = CommandsList::create(dir.path());
        let mut harness = Harness::new_ui(move |ui| {
            render(&mut state, &mut commands_list, "", ui);
        });
        harness.run();
    }

    #[test]
    fn test_render_with_commands_covers_loop_body() {
        let dir = tempfile::tempdir().unwrap();
        let mut commands_list = CommandsList::create(dir.path());
        commands_list.add(make_cmd());
        let mut state = ExecuteState::default();
        let mut harness = Harness::new_ui(move |ui| {
            render(&mut state, &mut commands_list, "", ui);
        });
        harness.run();
    }

    #[test]
    fn test_render_delete_command() {
        let dir = tempfile::tempdir().unwrap();
        let mut commands_list = CommandsList::create(dir.path());
        commands_list.add(make_cmd());
        let state: (ExecuteState, CommandsList) = (ExecuteState::default(), commands_list);
        let mut harness = Harness::new_ui_state(
            |ui, (st, cl): &mut (ExecuteState, CommandsList)| {
                render(st, cl, "", ui);
            },
            state,
        );
        harness.get_by_label("🗑").click();
        harness.run();
        assert!(harness.state().1.get().is_empty());
    }

    #[test]
    fn test_play_button_triggers_exec() {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("RUROCO_CONF_DIR", dir.path());
        let mut commands_list = CommandsList::create(dir.path());
        commands_list.add(make_cmd());
        let state: (ExecuteState, CommandsList) = (ExecuteState::default(), commands_list);
        let mut harness = Harness::new_ui_state(
            |ui, (st, cl): &mut (ExecuteState, CommandsList)| {
                render(st, cl, "", ui);
            },
            state,
        );
        harness.get_by_label("▶").click();
        harness.run();
        let cmd = make_cmd();
        assert_eq!(harness.state().0.color_for(&cmd), colors::RED);
    }

    #[test]
    fn test_exec_command_empty_key_sets_err() {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("RUROCO_CONF_DIR", dir.path());
        let mut state = ExecuteState::default();
        let cmd = make_cmd();
        super::exec_command(&mut state, "", cmd.clone());
        assert_eq!(state.color_for(&cmd), colors::RED);
    }

    fn exec_and_wait(state: &mut ExecuteState, key: &str, cmd: &CommandData) {
        super::exec_command(state, key, cmd.clone());
        assert_eq!(state.color_for(cmd), colors::YELLOW);
        for _ in 0..1000 {
            state.poll_running();
            if state.running.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("command did not finish");
    }

    fn setup() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("RUROCO_CONF_DIR", dir.path());
        (dir, crate::client::gen::Generator::create().unwrap().gen().unwrap())
    }

    #[cfg(feature = "with-server")]
    #[test]
    fn test_exec_command_sets_ok_when_the_command_was_successful() {
        use crate::client::send::fake_server::{FakeServer, Step};
        use crate::common::command_result::CommandResult;
        let (_dir, key) = setup();
        let server =
            FakeServer::start(&key, &[Step::Reply, Step::Finish(CommandResult::Succeeded)]);
        let cmd = CommandData {
            address: server.address.to_string(),
            ..make_cmd()
        };
        let mut state = ExecuteState::default();
        exec_and_wait(&mut state, &key, &cmd);
        assert_eq!(state.color_for(&cmd), colors::GREEN);
    }

    #[test]
    fn test_exec_command_sets_err_when_nobody_answers() {
        let (_dir, key) = setup();
        let cmd = CommandData {
            address: "255.255.255.255:1234".into(),
            ..make_cmd()
        };
        let mut state = ExecuteState::default();
        exec_and_wait(&mut state, &key, &cmd);
        assert_eq!(state.color_for(&cmd), colors::RED);
    }
}
