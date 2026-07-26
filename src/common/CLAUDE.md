# src/common/

Code shared by client, server, commander, and ui. Subdirs: `crypto/`, `protocol/`, `android/`.

- `ipc.rs`: the server <-> commander IPC contract - `CommanderData` (cmd_hash[0:8] + ip[8:24]) plus
  `get_commander_unix_socket_path`. Server produces + connects, commander consumes + binds. Gated
  behind `any(with-server, with-commander)`; no crypto/network deps. (The config structs are *not*
  shared: `ConfigServer` lives in `server::config`, `ConfigCommander`/`ConfigCommands` in
  `commander::config`; they just read the same `config.toml`/`commands.toml` files.)

Cross-cutting helpers worth knowing:

- `logging.rs`: the project's own logger. `info()`/`debug()`/`error()` take `impl Display`, so
  pass owned values: `info(format!(...))` or `info("literal")`, never `info(&format!(...))` (that
  borrows a temporary and reads worse). `debug()` only prints when `RUROCO_LOG=debug`
  (case-insensitive, read once). ANSI colors only on a TTY; millisecond UTC timestamps. No
  external log crate.
- `fs.rs`: `write_atomic()`/`write_atomic_with_mode()` (temp file + `fsync` + rename, optional
  permission bits; used for counter/blocklist/commands list, the self-update binary swap and its
  `.old` snapshot; gated behind `any(with-client, with-server)`, and their tests carry the same
  gate), `resolve_path()`, and ownership helpers (`nix`).
  The temp file is opened with `create_new` (`O_EXCL`) and its mode set **at open time**, then
  chmod'ed again after writing. All three parts matter and pull in different directions:
  `create_new` stops a symlink planted at the temp path (a sibling of the target) from being
  followed and written through; the mode at open time means the contents are never briefly
  readable more widely than the final mode allows; and the chmod afterwards undoes the umask, which
  masks the requested mode and would otherwise turn `0o500` into `0o400` under `umask 0077` and
  strip a replaced binary's exec bit. Applying a mode without an owner-write bit is fine, since the
  descriptor we already hold is not re-checked against it.
  With no explicit mode the temp file is created `0o600` rather than umask-default, so a future
  caller that forgets to pass one gets a private file instead of a world-readable one. A failed
  write removes its temp file, so "atomic" means the target was replaced or nothing changed.
- `blake2b_u64()` (command-name hashing, shared by client and server) lives in `crypto/mod.rs`
  and is re-exported via `common`; `mod.rs` has `normalize_ip()` (collapse IPv6-mapped IPv4 back
  to v4).
- `instance_lock.rs`: generic single-instance guard (`InstanceLock::acquire(path, msg)`), an
  exclusive non-blocking `flock(2)` on a persistent file rather than a PID file - no stale-lock
  state to detect or clean up, a crashed process releases it automatically. Gated behind
  `any(with-client, with-commander)`, so it is also available to `with-server` (a superset of
  `with-commander`). Used by `client::lock::ClientLock` (thin wrapper, same public API as before),
  by the commander's `create_listener` (`<socket_dir>/commander.lock`, guards against a second
  instance stealing the live Unix socket), and by the server's `run()`
  (`<blocklist_dir>/server.lock`, guards against two servers sharing a blocklist).
