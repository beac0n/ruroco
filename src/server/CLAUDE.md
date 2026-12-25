# src/server/

The network-facing daemon (unprivileged, `with-server`): owns the UDP socket, decrypts, validates,
and writes to the Unix socket. All modules here are server-only: `listener.rs` (the `Server` struct
+ run loop), `socket.rs`, `handler.rs`, `handshake.rs`, `blocklist.rs`, `rate_limiter.rs`, `signal.rs`, `keys.rs`.

This is one half of the privilege separation; the **commander** (root) is the top-level
`src/commander/` module (separate process, separate binary, `with-commander` feature - no OpenSSL,
no UDP/decrypt code). The only thing shared between the two processes is the IPC contract
(`CommanderData` + the Unix socket path) in `src/common/ipc.rs`. `config.toml` is one physical file
read by both, but each side has its own view: `server::config::ConfigServer` (here) reads the
server-only fields, `commander::config::ConfigCommander` reads the commander-only ones; `config_dir`
(and the optional `socket_dir`) overlap, so both resolve the same socket. The server also takes an
optional `blocklist_dir` (defaults to `config_dir`) so the blocklist can live in a `StateDirectory`
while `config_dir` stays read-only. `keys.rs`/`socket.rs` hang the server-only inherent methods off
`ConfigServer` (crypto handlers, UDP socket, blocklist) via separate `impl` blocks.

The recv buffer is `MSG_SIZE + 1`, deliberately one byte larger than a packet, and the loop demands
`count == MSG_SIZE` exactly. `recv_from` truncates an oversized datagram to the buffer and reports
what it *copied*, not the datagram's real length, so a buffer of exactly `MSG_SIZE` made every
oversized datagram indistinguishable from a valid one: a valid 94-byte packet with junk appended
was accepted and executed. Don't shrink the buffer back to `MSG_SIZE`.

Request flow: `socket.rs` receives a 94-byte datagram (supports systemd socket activation, falls
back to binding `[::]`) -> decrypt via `CryptoHandler` -> `RateLimiter::check` (per-IP, ~1s window,
`max_requests_per_second`, default 2) -> deserialize `ClientData` -> validate: replay (blocklist),
`dst_ip` in config, strict src_ip match -> on success, persist the new counter and reply with a
challenge -> the matching answer arrives -> send a 24-byte `CommanderData` (cmd_hash[0:8] +
ip[8:24]) to the commander and reply `ACCEPTED`, later `FINISHED` with the `CommandResult`. The commander runs the configured shell
command with `$RUROCO_IP` set to the client IP.

Challenge (`handshake.rs`): a request alone proves nothing about its sender, since anybody who
captured it (and kept it from arriving) can send it from their own address and would get
`$RUROCO_IP` set to that. The nonce is encrypted with the shared key and bound to the IP:port it
was sent to, so only a key holder at that address can answer.
- Reply only after full validation. A reply to anything else would tell a scanner that ruroco runs
  here. All messages have the same size, so there is no amplification either.
- One `PendingCommand` per key id, a newer request replaces it. This bounds memory without a sweep.
- A repeated answer is replied to again, but never executed again. The client repeats it to ask for the
  result, so lost packets need no extra handling, and the server only looks at the (non-blocking)
  commander stream when asked: the run loop never waits for a command.
- `RESULT_TIMEOUT` must stay longer than the client's, else late questions hit the rate limit.
- `is_handshake_peer` lets answers skip the rate limit, else the default of 2 requests per second
  would drop retries.
- `send_from` replies from the IP the client contacted, which matters on hosts with several
  addresses: the client's socket is connected and drops everything else. It falls back to a plain
  `send_to` if that IP isn't local (1:1 NAT). It works on the systemd-activated socket despite
  `RestrictAddressFamilies=AF_UNIX`, since that only restricts creating sockets.
- Not solved here: somebody relaying all messages live through their own address. The client detects it
  for public IPv6 addresses.

Config: `ConfigServer` (the server's view of `config.toml`, in `server::config`: `ips`,
`config_dir`, rate limit, clock skew). The commander reads the same file via its own
`ConfigCommander`, and the command set lives in a separate `commands.toml` (`ConfigCommands`,
`commander::config`). IPs are `normalize_ip`'d on load.

Gotchas:
- Blocklist (`blocklist.rs`, msgpack-persisted) stores the max counter per key_id and blocks
  `counter <= last_seen` (the check is `>=`, so an *equal* counter is a replay). On startup every
  key's floor is seeded to `UNSEEN_KEY_FLOOR` (0), i.e. the first packet from a key with no
  blocklist entry is accepted whatever its counter, and monotonic enforcement starts from there.
  **Do not "harden" this by seeding to `now_nanos()`.** The counter is a *sequence*, not a
  timestamp: the client seeds it from the clock once and then only does `+1` per send, so it never
  meaningfully leaves its seed. A wall-clock floor is therefore newer than any long-installed
  client's counter, and every packet is rejected as a replay, permanently and (rejections being
  silent) with no explanation on the client, until a manual `reseed`. That is what a fresh
  install, a lost blocklist, a second server, or a key added after the client's first run all look
  like. Commit 4626c19 did exactly this and had to be reverted. The cost of floor 0 is accepted
  and deliberate: a server with no blocklist entry for a key will send a challenge for a captured packet once.
  Two clients sharing one key locking each other out is likewise **intended**, not a bug: one
  sequence per key means a second writer is indistinguishable from a replay, so key sharing fails
  loudly. Don't "fix" that either; see SECURITY.md's "One key per client".
  `handler.rs` also rejects `counter > now_nanos() + max_clock_skew_seconds` (default 3600) without
  touching the blocklist, so a future-dated packet can't permanently lock out a key.
- `run()` holds an `InstanceLock` at `<blocklist_dir or config_dir>/server.lock` for the whole
  loop, so a second server (e.g. the systemd unit plus a manual run) can't share the blocklist:
  two instances would keep independent in-memory replay floors and last-write-wins on save.
  The lock lives beside the blocklist, not in `config_dir`, because the shipped unit mounts
  `config_dir` read-only (`ProtectSystem=strict`) and only the `StateDirectory` is writable.
  It is taken in `run()` rather than `create()` on purpose: `create()` is used in tests to build
  and inspect servers, and `tests/conf_dir` is shared, so locking there made parallel tests flaky.
  The residual gap is that a losing instance's `create()` still reads and rewrites the blocklist
  before `run()` refuses it, which could roll back a counter the winner advanced in that window.
  It self-heals: the winner keeps its in-memory state and rewrites on the next knock.
- `rate_limiter.rs` is in-memory only (resets on restart); it is throttling, not replay defense.
  Two caps over a ~1s window: per-source-IP throttles one chatty or abusive peer, global bounds
  total decrypt work under a flood of spoofed sources (which the per-IP map alone cannot stop,
  since every spoofed address looks like a brand-new peer with a fresh counter). Ordering is
  deliberate and load-bearing in both directions:
  - For a **known** IP the per-IP cap is checked first, so a peer over its own limit never eats
    global budget meant for everyone else.
  - For an **unknown** IP the global cap is checked *before* the map entry is created. Inserting
    first (as it did originally) meant a flood of unique spoofed IPs grew the map at packet rate
    even while every one of those packets was being rejected, so the limiter amplified the attack
    it exists to bound.
  The sweep is throttled to at most once per window rather than running on every packet: a
  per-packet `retain` is O(map), which made a flood cost O(n²). Lingering stale entries are
  harmless because `bump` resets any slot whose window has elapsed, so a stale entry behaves
  exactly like a fresh one. Together the two changes bound the map at roughly `2 * max_global`
  entries (two windows' worth) instead of leaving it unbounded.
  Both caps must be `> 0`; `ConfigServer::deserialize` rejects `0` at load. A zero cap would mean
  "reject every packet", which is a broken config, not a mode worth supporting per-packet. It also
  keeps `bump` honest: its window-reset branch doesn't consult `max`, so a `max` of 0 would
  otherwise leak exactly one packet per window.
- Strict mode only enforces src_ip when the client set `strict` and included a src_ip.
- `signal.rs` traps SIGTERM/SIGINT into an atomic checked each loop for clean shutdown.
- The run loop logs each successful receive at debug (not info), so a packet flood can't spam the
  journal by default. On a `recv_from` error it classifies by kind: `WouldBlock`/`TimedOut` (no
  packet within the read timeout) and `Interrupted` (a signal interrupted the syscall, e.g. our own
  SIGTERM/SIGINT handler) are expected and just retry; anything else (e.g. a dead fd after a socket
  activation issue) is treated as unrecoverable and the loop gives up immediately (`bail!`,
  restarted by systemd's `Restart=always`) rather than spinning at 100% CPU on a socket that will
  never un-break itself. Every per-packet failure (garbage, wrong-size, rate-limited, unknown-key,
  replayed, ...) is attacker-triggerable, so `log_throttled_error` always logs it at debug but only
  surfaces an `error` line once per `ERROR_LOG_INTERVAL` (5s), folding the suppressed count into the
  next line - a flood can't spam the journal at error level either.

Tests: encrypt a packet into `client_recv_data` via a helper, then assert validation/replay; an
integration test spins a commander thread and checks the command actually runs.
