# src/commander/

The privileged executor (runs as root), a separate process/binary from the server for privilege
separation. Builds under `with-commander`, which links **no** OpenSSL and none of the UDP/decrypt
path (`with-server` is a superset of it). It trusts the Unix socket; see the threat model in
`.todo/03`.

- `mod.rs`: the `Commander` struct + accept loop (`run` -> `run_cycle` -> `read`). Reads a 24-byte
  `CommanderData` off the Unix socket, looks the `cmd_hash` up in its `cmds` map (built from
  `ConfigCommands`), and dispatches. Unknown hash -> error, no execution. Then
  writes one `CommandResult` byte back; the output stays in the log, it may be sensitive. Re-exports
  `run_commander`, `CliCommander`, `ConfigCommands`.
- `exec.rs`: socket lifecycle (`create_listener`, ownership/perms) and `run_command` (spawns
  `sh -c`, sets `$RUROCO_IP`, sanitizes the IP). `create_listener` first acquires a
  `common::instance_lock::InstanceLock` at `<socket_dir>/commander.lock`, returned alongside the
  listener for `run()` to hold for the process's lifetime - without it, a second commander
  instance started by mistake would silently `remove_file` the live socket out from under the
  first and rebind at the same path, splitting traffic between two processes instead of failing
  loudly (systemd's own single-instance service management prevents this in normal operation; this
  guards the manual-start case). It then tightens the process umask to `0o077` around `bind()` so
  the socket is created owner-only from its first instant, restoring the previous umask regardless
  of outcome - without this, `bind()` creates the file at a umask-dependent default and the
  explicit `chmod` to the real mode only runs after, leaving a window where the freshly bound (and
  world-guessable-name) socket is connectable by anyone.
  Because mode `0o204` gives the group no bits at all, the socket's **owner is the only thing that
  decides who can connect**, so `socket_group` is cosmetic and only `socket_user` matters. Both are
  required: `change_file_ownership` treats an empty name as "don't chown", which would silently
  leave the commander's own user as owner and fail every knock with permission denied on the
  *server* side, far from the cause. `ConfigCommander::deserialize` therefore rejects an empty
  value for either. The test-only `Default` still uses empty strings, so tests can bind a socket
  without chowning to a real user, which needs root.
  Execution is sequential (no threads) with
  a timeout: stdout/stderr go to temp files (never pipes, so a chatty command can't dead-lock the
  poll loop), `try_wait` is polled every 50ms, and at the deadline the whole process group gets
  SIGKILL and `sh` is reaped. The child is spawned with `process_group(0)` precisely so that group
  exists: killing only `sh` left a backgrounded grandchild running, so the timeout bounded the
  shell rather than the work. `kill_process_group` then kills `sh` directly as well, even when the
  `killpg` succeeded. That is not belt-and-braces for its own sake: if the group kill ever does
  nothing (no `process_group`, so the pgid names another group or none), the `wait` that follows
  blocks for as long as the runaway command runs, turning a timeout into a hang. Those temp files are opened with `create_new` (`O_EXCL`) and
  mode `0600` via `create_output_file`, never `File::create`: the commander is root and the path
  lives in a world-writable temp dir, so a plain create would follow a pre-planted symlink and
  truncate whatever it points at. `O_EXCL` turns that into an error instead (fail closed, the
  command doesn't run). The shipped unit's `PrivateTmp=true` already isolates /tmp; this covers
  manual and non-systemd runs, which it doesn't. Exploiting it needs the attacker to guess the
  nanosecond in the filename, so this is defence in depth rather than a live hole. `run_commander(CliCommander)` is the entry point. IP
  routability itself (which addresses may reach `$RUROCO_IP`) lives in `ip_filter::is_routable`;
  `exec.rs` just logs and gates on it.
- `ip_filter.rs`: pure `is_routable(IpAddr) -> bool`, rejecting loopback/private/link-local/
  multicast/broadcast/documentation/CGNAT/benchmarking/reserved ranges for both v4 and v6 (a few
  of these mirror std methods still gated behind the unstable `ip` feature - see the doc comments
  for which, and swap to std once stabilized). Three v6 forms need special handling because they
  carry an IPv4 address that the plain v6 range checks can't see:
  - IPv4-*mapped* (`::ffff:0:0/96`) never reaches the v6 path at all: `common::normalize_ip`
    collapses it to a `V4` first, so it goes through `is_ipv4_rejected`.
  - IPv4-*compatible* (`::/96`, e.g. `::10.0.0.1`) is rejected wholesale. It is deprecated by
    RFC 4291 §2.5.5.1, so nothing legitimate uses it, and tooling that does resolve it back to a
    bare IPv4 makes `::10.0.0.1` an easy way to smuggle a private address into `$RUROCO_IP`.
  - 6to4 (`2002::/16`) and Teredo (`2001:0::/32`, client address stored bit-inverted) are rejected
    only when the IPv4 they embed is itself non-global, per RFC 3964 §4.3. Not a blanket ban:
    these are real transition mechanisms and a peer behind a public IPv4 is legitimate.
  Because embedded addresses skip `is_routable`'s generic unspecified/loopback/multicast checks,
  `is_ipv4_rejected` repeats those three itself. That is redundant for a top-level v4 and load
  bearing for an extracted one, so don't "simplify" it away.
- `config.rs`: `ConfigCommander` (the commander's view of the shared `config.toml`: `config_dir` +
  `socket_user`/`socket_group`, ignoring the server-only fields), `ConfigCommands` (the
  `commands.toml` name -> shell map, looked up by `blake2b_u64`), and `CliCommander` (`--config` and
  `--commands`). Parse errors must never embed the file contents: `commands.toml` is root-only
  `0600` precisely so the unprivileged server can't read the command set, and a syntax error used
  to dump the whole file into stderr/journald, handing it to anyone with journal access. The path
  context is added by `create_from_path`, so the message names the file; the `toml` crate's own
  error already reports only the offending line plus position, which keeps it debuggable. The command set is read **only** by the commander. A commands.toml value is either
  a plain string (default 30s timeout) or `{ cmd = "...", timeout_sec = N }` (untagged serde enum);
  `get_hash_to_cmd` resolves both into `CommandSpec { cmd, timeout }`. Tests build the map via
  `ConfigCommands::from_map`.

The one thing shared with the server lives in `common::ipc`: the IPC contract `CommanderData` +
`get_commander_unix_socket_path` - the server *produces* `CommanderData` and connects; the commander
*consumes* it and binds. `config.toml` is read by both processes, but each through its own struct
(`ConfigCommander` here, `ConfigServer` in `server::config`); `config_dir` (and the optional
`socket_dir`, which relocates the socket to e.g. a `RuntimeDirectory`) overlap.
