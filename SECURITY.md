# Security Policy

## Reporting a Vulnerability

Please use the [Security Advisories](https://github.com/beac0n/ruroco/security/advisories/new) feature to report
vulnerabilities.

## Supported versions

ruroco follows SemVer. Security fixes land on the latest minor release; older minors do not receive backports.

| Version  | Supported          | Notes                                                              |
| -------- | ------------------ | ------------------------------------------------------------------ |
| 0.16.x   | :white_check_mark: | Current line. Challenge before a command runs, signed checksums.   |
| 0.15.x   | :x:                | No challenge, incompatible with 0.16.x. Upgrade.                   |
| 0.14.x   | :x:                | AES-256-GCM packets, incompatible with newer versions. Upgrade.    |
| < 0.14.0 | :x:                | Pre-signing releases; updates cannot be verified. Upgrade.         |

When a fix ships, update with `ruroco-client update` (client) and `ruroco-client update --server` (server binaries);
both verify the Ed25519 signature before replacing anything on disk.

## Format versioning and stability

The UDP wire packet carries an explicit version marker, `PROTOCOL_VERSION`, as the first byte of
the AES-256-GCM-SIV plaintext. It is authenticated (so it cannot be tampered with on the wire) and
checked before any field is interpreted: a packet of an unknown version is rejected fail-closed,
never reinterpreted. The byte is added now, pre-1.0, because it cannot be introduced later without
an undetectable break, and it is what lets a future server distinguish and support multiple packet
versions during a migration. Bump `PROTOCOL_VERSION` on any incompatible plaintext/framing change.

The on-disk formats are local state, not cross-version wire contracts, and need no version field:

- `blocklist.msgpck` is msgpack of the `Blocklist` struct, so any incompatible schema change makes
  deserialization fail (surfaced as "Could not create blocklist from vec"): it already fails closed.
- The client counter file is a single raw big-endian `u128`; a fixed-width integer has no internal
  layout that can change incompatibly, and it is recoverable at any time with `ruroco-client reseed`.

## Threat model

ruroco's job is narrow: deliver an authenticated, encrypted request that names (by hash) a pre-configured action, make
sure that it comes from a holder of the key, and run that action on the server. There is no session and no tunnel. The
model below states what we defend against, what we explicitly do not, and how keys are managed over their lifetime.

### System boundaries

- **Client** (untrusted position on the internet): holds the shared key, sends 94-byte packets. Never learns the
  command strings; only sends a Blake2b-64 hash of a command name.
- **Server** (network-facing, unprivileged): receives packets, decrypts, validates, forwards a command hash to the
  commander over a local Unix socket. Only replies to packets that passed validation. Holds the shared key(s).
- **Commander** (root, not network-facing): owns `commands.toml`, maps the hash to a command string, runs it. Trusts
  the local Unix socket.

The trust boundary that matters most is between server and commander: hostile-input parsing and crypto stay in the
unprivileged server; only a fixed-size message of `(command hash, IP)` crosses the socket into the root process.

### In-scope attacks (defended)

- **Replay.** Every accepted packet's counter (a u128, seeded from a nanosecond timestamp and incremented per send) is
  recorded per key id in a persisted blocklist (`blocklist.msgpck`). A packet is accepted only if its counter is
  strictly greater than the last one seen for that key. Identical packets (retransmits, captures, adversarial replays)
  are rejected. See `src/server/blocklist.rs`.
  The one gap: a key with **no blocklist entry at all** has a floor of 0, so its first packet is accepted whatever its
  counter, and only then does monotonic enforcement begin. A captured packet can therefore be replayed once against a
  server that has never seen that key: a fresh install, a rebuilt host, or a wiped/relocated `blocklist_dir`. This is
  accepted deliberately. The counter is a sequence rather than a wall-clock value, so seeding new keys to "now"
  instead would reject every packet from any client whose counter predates the server, permanently and with no
  explanation for the user, since the server does not reply to them. Keep `blocklist_dir` on persistent storage
  (the shipped unit uses `StateDirectory=ruroco`, i.e. `/var/lib/ruroco`) and this window never opens.
- **Forward-dated / clock-jump packets.** A counter further in the future than `now + max_clock_skew_seconds` is
  rejected and does *not* advance the blocklist, so a single bogus far-future packet cannot lock out a key.
- **Packet forgery without the key.** Packets are sealed with AES-256-GCM-SIV (RFC 8452). Without the 256-bit key an
  attacker cannot produce a packet that authenticates, nor read the command hash / counter of a captured one.
- **Source-IP spoofing.** A command may pin the requesting IP (`$RUROCO_IP`). The server checks the packet's claimed
  source IP against the real UDP source unless `--permissive` is set. With `--permissive` the operator is expected to
  supply a verified external IP (e.g. from an IP-echo service). All IPs are normalized to IPv6-mapped (16 bytes). The
  packet also pins the destination IP, which must be in the server's configured `ips`.
- **Captured requests sent from another address.** A request alone never runs a command. The server replies with a
  challenge (random 128-bit nonce, encrypted with the shared key), and only runs the command if the answer arrives within
  5 seconds from the same IP and port. An attacker who captures a request, keeps it from reaching the server and sends it
  from their own address gets a challenge they can not answer. An answer is only valid for the address its challenge was
  sent to. See `src/server/handshake.rs`.
- **Flooding / DoS (amplification and state exhaustion).** The server only replies to valid packets, with a packet
  of the same size, so it cannot be used as a UDP amplifier.
  A per-source-IP rate limiter (`src/server/rate_limiter.rs`) caps requests per second and
  lazily evicts stale entries so a flood of spoofed unique source IPs cannot grow server memory without bound.
- **Port scanning / fingerprinting.** The server does not reply to packets that are invalid, replayed or
  encrypted with an unknown key, so scanning reveals nothing. Somebody who can observe the traffic sees the replies.
- **Supply-chain (release tampering).** Every release contains `SHA256SUMS`, signed with Ed25519 in CI. The client embeds
  the public key at build time and verifies the signature and the checksums before writing any update to disk. The file
  names in `SHA256SUMS` contain role and version, so old signed binaries can not be published as a newer version or in
  place of another binary. Without an explicit `--version` the client never installs an older version than its own.
  Releases before `v0.16.0` only have a signature per binary, which does not prove the version. They are only installed
  if the user asks for that version.
- **Command enumeration from a compromised server.** Commands live in `commands.toml`, read only by the root commander
  (installed `root`-owned, mode `0600`). A compromised server process cannot read the command set and, because commands
  are referenced by hash, can only trigger commands whose hashes it observes in live traffic, never dormant ones.

### Out-of-scope / accepted risks

- **Symmetric key on the network-facing server.** The unprivileged server holds the same secret needed to *create*
  valid packets, so compromising the server process yields packet-forgery capability against that one deployment. We
  accept this rather than move to an asymmetric authenticator (see "Cryptographic design" below for the full
  rationale).
- **Nonce / message-volume limit.** A fresh random 96-bit IV is generated per packet. Because AES-256-GCM-SIV is
  nonce-misuse-resistant, a repeated IV only ever reveals whether two plaintexts were identical (which the replay
  counter already rejects), not key material. There is therefore no practical birthday-bound message ceiling per key.
- **Trust of the local Unix socket.** The commander trusts whatever arrives on its socket (`0o204`: server writes,
  commander reads). Any local process able to write that socket as the server user can request command execution. This
  is by design: privilege separation protects the root command set and the host, not against a fully compromised host.
- **Compromised client.** A stolen client key lets an attacker fire the whitelisted actions for that deployment. It
  does not grant a network position or reveal the command strings. Limit blast radius by scoping commands narrowly and
  using one key per client (see below).
- **Local clock dependency.** The counter is seeded from the client's clock on first use. A client that is reseeded
  (or freshly installed) while its clock is rolled back below the server's last-seen counter for that key will have
  packets rejected until reseeded again with a correct clock (`ruroco-client reseed`). Once seeded, ordinary sends
  only increment, so a later clock change does not affect them.
- **Traffic analysis / metadata.** Packet size is fixed and contents are encrypted, but an observer can still see that
  a 94-byte UDP packet was sent to the server, and when.
- **Rate limiting keyed on a spoofable source IP.** The limiter runs before a sender is known, so nothing
  prevents an attacker from spoofing a UDP source address. This means the per-IP and global caps in `src/server/rate_limiter.rs` can themselves
  be abused pre-authentication: spoofing a legitimate client's address can burn that client's per-IP budget, and
  spraying enough distinct spoofed sources can trip the global cap and rate-limit all knocks. We accept this because
  the limiter's job is to bound decrypt work under a flood, not to defend a specific IP's availability. A request that
  is dropped this way stays unused, but whoever captured it can not answer the challenge.
- **Relaying the whole exchange live.** An attacker who controls the client's connection (router, provider) can forward
  request, challenge and answer through their own address while the client is sending. The server then sees the address
  of the attacker and uses it as `$RUROCO_IP`, unless the client sent `--ip`. If the client sends from a public IPv6
  address, it compares it with the address the server sees and does not answer the challenge if they differ. Behind NAT
  it does not know its own public address, so it can only print the one the server sees. Tying access to a key instead of an
  address needs a tunnel, e.g. WireGuard.

### Key lifecycle

- **Generation.** `ruroco-client gen` (or the UI) produces a base64 string of `8-byte key id || 32-byte key`, drawn
  from OpenSSL's CSPRNG. Keys are held in `Zeroizing`/`ZeroizeOnDrop` buffers and never logged (only the key id is).
- **Distribution.** Copy the generated `.key` file to the server config dir (default `/etc/ruroco/`, the server loads
  every `*.key` there) and keep the matching string on the client, ideally in a password manager or the keyring via
  `secret-tool`. Treat the key as a shared secret in transit: move it over an already-secure channel.
- **One key per client.** Each client must have its own key. Sharing a key across clients desynchronizes the per-key
  counter and causes the server to reject the lagging client (see README troubleshooting). That rejection is the
  intended behaviour, not a limitation to be worked around: the counter is a single monotonic sequence per key, so two
  clients writing to it are indistinguishable from a replay, and the server refuses the older one by design. It is
  what makes key sharing fail loudly instead of silently letting two devices act as one identity. Any change that
  lets concurrent clients share a key would have to weaken the strict-ordering rule that replay protection depends on.
  Per-client keys also bound the blast radius of a single compromise and allow targeted revocation.
- **Rotation.** Generate a new key, copy it to the server config dir alongside the old one, switch the client to the
  new key, then delete the retired `.key` file from the server and the client store. The server loads all `*.key`
  files, so rotation is a drop-in/drop-out with no downtime.
- **Compromise / revocation.** To revoke a key, delete its `.key` file from the server config dir and restart the
  server; packets bearing that key id will then fail to decrypt and be dropped. Rotate any client that shared the key.
- **Counter recovery.** If a client's counter file is lost/corrupted or the clock jumped, `ruroco-client reseed`
  resets the local counter to the current nanosecond timestamp so packets are accepted again, without changing the key.
- **GUI key storage differs by platform, and neither is at rest-encrypted.** The desktop GUI never persists the key
  it holds in memory: it must be re-entered (typed or pasted) every launch. The Android GUI persists it in
  `SharedPreferences` (`src/common/android/prefs.rs`) so it survives app restarts, but that store is plaintext on
  disk - readable by anything with root or a backup of the app's private storage, same as most Android apps that
  cache a credential for convenience. This is accepted for now (no hardware-backed Android Keystore integration),
  traded for not having to retype the key on every launch; treat a compromised or rooted Android device as key
  compromise and rotate.

## Cryptographic design and an accepted risk

Packets are authenticated and encrypted with a shared-secret AES-256-GCM-SIV key (key id + key), not with an asymmetric
signature scheme. This is a deliberate choice:

- One AEAD gives both confidentiality and authenticity in an 86-byte payload (94-byte packet). It hides the command
  hash and replay counter from on-path observers while authenticating them.
- AES-256-GCM-SIV (RFC 8452) is nonce-misuse-resistant: a repeated 96-bit IV is not catastrophic (it only reveals
  whether two plaintexts were identical, which the replay counter already rejects), so the fresh random IV per packet
  carries no birthday-bound message ceiling in practice. A signature-only asymmetric scheme would
  authenticate but leak the plaintext, and restoring confidentiality with a sealed-box (ephemeral-key) construction
  would enlarge the packet. Speed is not the main reason (signature verification is microseconds); packet size,
  confidentiality, and key-management simplicity are.

**Accepted risk:** the unprivileged, network-facing server holds the same secret needed to *create* valid packets, so
compromising the server process yields packet-forgery capability. We accept this instead of moving to an asymmetric
authenticator, for these reasons:

- Keys are per-deployment and unique, so a stolen key forges only against that one deployment.
- The server does not hold the command set. Commands live in a separate `commands.toml` read only by the root
  commander (installed `root`-owned `0600`). A compromised server cannot enumerate the configured commands, and since
  commands are referenced by hash it can only trigger commands whose hashes it observes in live traffic, not dormant
  ones.
- In this split-process design the benefit of asymmetric crypto would be limited anyway: the root commander trusts the
  local Unix socket, so a compromised server can already drive it directly. The only real improvement would be making
  the commander verify packets itself, which we reject because it would move hostile-input parsing and crypto into the
  privileged root process.
- Replay is bounded by the per-key blocklist: a forged packet still needs a counter that has not been seen.
