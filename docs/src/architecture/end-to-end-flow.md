# End-to-End Flow

This chapter follows one command from the moment you press Enter on the client to the moment
the shell command runs on the server. It is the single most important page for understanding how
the modules fit together. Each step links to the leaf chapter that documents it in detail.

## The whole journey at a glance

```mermaid
sequenceDiagram
    autonumber
    participant U as User (CLI or GUI)
    participant C as client (src/client)
    participant Net as UDP network
    participant S as server (unprivileged)
    participant Sock as Unix socket
    participant Cmd as commander (root)
    participant Sh as shell

    U->>C: ruroco-client send -a host:port -k KEY -c open_port
    Note over C: acquire single-instance lock
    C->>C: resolve host to IP(s), filter by --ipv4/--ipv6
    loop for each destination IP, until one answers (2 attempts each)
        C->>C: increment + persist counter (u128 ns)
        C->>C: ClientData::create(cmd, strict, src_ip, dst_ip, counter)
        C->>C: serialize, encrypt, prepend key_id => 94-byte packet
        C->>Net: send request
    end
    Net->>S: 94-byte datagram arrives
    S->>S: RateLimiter::check(source_ip)
    S->>S: look up CryptoHandler by key_id, decrypt + GCM tag verify
    S->>S: deserialize ClientData (58 bytes)
    S->>S: validate (replay, dst_ip, strict src_ip)
    S->>S: persist new counter to blocklist
    Note over S: nothing was sent to the client until here
    S->>C: challenge (counter, random nonce, client IP)
    C->>S: answer (same counter and nonce)
    S->>S: same IP and port, same nonce, within 5 s
    S->>Sock: send 24-byte CommanderData (cmd_hash + ip)
    S->>C: accepted
    Sock->>Cmd: 24 bytes
    Cmd->>Cmd: look up command string by hash
    Cmd->>Sh: sh -c "<command>" with RUROCO_IP set
    Sh-->>Cmd: exit status
    Cmd->>S: result (1 byte)
    C->>S: answer again, every 250 ms
    S->>C: finished (result)
```

## Phase 1: the client builds and sends the packet

Driven by `Sender::send` ([send/](../client/send.md)).

1. **Lock.** The client acquires a PID-based single-instance lock at `<conf_dir>/client.lock`
   so two runs cannot race the counter ([lock.rs](../client/counter-lock-gen-util.md)).
2. **Resolve.** The destination `--address` is resolved to one or more IPs, filtered by the
   `--ipv4` / `--ipv6` flags. The client then tries them one after the other.
3. **Counter.** For each attempt it increments the persistent counter and writes it to disk
   immediately. The counter is a `u128` nanosecond value, seeded to "now" on first use, and is
   strictly increasing ([counter.rs](../client/counter-lock-gen-util.md)). This is what makes
   replays impossible.
4. **Build plaintext.** `ClientData::create` hashes the command name with Blake2b-64 and packs
   `version`, `cmd_hash`, `counter`, `strict`, `src_ip`, `dst_ip` into a fixed **58-byte** layout
   ([Wire Protocol](./protocol.md)). Note the inversion: the CLI flag is `--permissive`, but the
   packet carries `strict = !permissive`.
5. **Encrypt.** The 58 bytes are encrypted with AES-256-GCM-SIV using the shared key. A fresh random
   IV is generated per packet. Output is `IV(12) || tag(16) || ciphertext(58)` = **86 bytes**
   ([Cryptography](./cryptography.md)).
6. **Frame.** The 8-byte `key_id` is prepended, giving the final **94-byte** packet. The key_id
   tells the server which shared key to use without revealing it.
7. **Send.** The datagram goes to the first destination. If no challenge arrives within 1 s, and 2 s
   for the second attempt, the client continues with the next IP.

## Phase 2: the server receives and validates

Driven by the server main loop and `handler.rs` ([Server Overview](../server/overview.md),
[handler.rs](../server/handler.md)).

1. **Receive.** `socket.rs` reads a datagram into a 94-byte buffer. The socket is either
   inherited from systemd socket activation or bound to `[::]` as a fallback
   ([socket.rs](../server/socket-signal.md)).
2. **Decode frame.** The first 8 bytes are the `key_id`; the remaining 86 are the ciphertext
   blob.
3. **Select key.** The server loads every `*.key` file in its config dir at startup; the `key_id`
   selects the matching `CryptoHandler` ([keys.rs](../server/config-keys.md)).
4. **Rate limit.** `RateLimiter::check` enforces a per-IP cap (default 2 requests/second). This is
   throttling, not security ([rate_limiter.rs](../server/blocklist-ratelimiter.md)).
5. **Decrypt.** AES-256-GCM-SIV decrypts and verifies the tag. A bad key or tampered packet fails the
   tag check and is dropped silently.
6. **Deserialize.** The 58-byte plaintext becomes a `ClientData` struct. The leading `version` byte
   is checked against `PROTOCOL_VERSION` (it is authenticated, so this happens after the tag verifies).
7. **Validate**, in order ([handler.rs](../server/handler.md)):
   - **Replay:** the counter must be strictly greater than the highest counter previously seen
     for this `key_id` (the blocklist floor). Equal counts as a replay
     ([blocklist.rs](../server/blocklist-ratelimiter.md)).
   - **Destination IP:** the `dst_ip` in the packet must be one of the server's configured IPs.
   - **Strict source IP:** if the client set `strict` and included a `src_ip`, it must match the
     real source IP of the datagram.
8. **Persist.** On success the new counter becomes the blocklist floor and is written to disk, so
   the same packet can never be accepted again, even across restarts.
9. **Challenge.** The server replies with a random nonce, encrypted with the shared key, and
   remembers the command together with the client's IP and port
   ([handshake.rs](../server/handler.md#the-challenge)).
10. **Answer.** The client decrypts the nonce and sends it back. The server accepts it only from the
    same IP and port, and only within 5 seconds.
11. **Forward.** The server sends a 24-byte `CommanderData` (`cmd_hash[0:8]` + `ip[8:24]`) over the
    Unix socket and confirms this to the client.
12. **Result.** The client repeats its answer until the server has the result from the commander.

## Phase 3: the commander executes

Driven by the top-level commander module (`mod.rs` + `exec.rs`) ([commander](../commander.md)).

1. **Receive.** The commander reads the 24-byte `CommanderData` from the Unix socket.
2. **Look up.** It hashes each configured command name with Blake2b-64 and finds the one matching
   `cmd_hash`. An unknown hash is logged and not executed.
3. **Execute.** It runs the configured shell string via `sh -c`, with the environment variable
   `RUROCO_IP` set to the requesting client's IP (so commands can reference `$RUROCO_IP`, for
   example to allow that exact IP through the firewall).
4. **Done.** The output and exit status are logged. Only a one-byte `CommandResult` goes back to the
   server, which passes it to the client.

## Why this shape

- **Two processes, one socket.** Splitting `server` (unprivileged, network-facing) from
  `commander` (privileged, local-only) means a bug in the parser cannot directly run privileged
  commands; it can only ever push 24 well-formed bytes through a Unix socket whose other end is
  the commander.
- **Counter written before send, floor written after accept.** The client advances its counter
  before sending and the server advances its floor only after accepting. Combined with the
  strictly-greater check, this guarantees monotonic, gap-tolerant replay protection even if
  packets are lost or reordered.
- **Silence before validation.** Without the key nobody gets a reply, so there is no oracle to probe.
- **Challenge before execution.** The request alone does not prove where its sender is. Without the
  challenge, somebody who captures a request and blocks the original could send it from their own
  address and get the port opened for it.

Continue with the [Wire Protocol](./protocol.md) to see the exact bytes, or jump straight into a
subsystem via [Client Overview](../client/overview.md) or [Server Overview](../server/overview.md).
