# src/client/send/

Sends a command and answers the server's challenge. `core.rs` = `Sender` + packet assembly,
`network.rs` = address resolution + the exchange with one destination, `fake_server.rs` = scripted
server for tests.

Flow (`Sender::create`): read the key from `cmd.key_file` into a `Zeroizing<String>` (the only
source; `SendCommand` has no `key` field, so a stray secret can't leak via `ps`, shell history, or
an in-memory bypass), matching the server side (`server::keys`) so the key string is wiped on drop
rather than left in freed memory.
Then (`Sender::send`): resolve `address` to `SocketAddr`s (filtered by `--ipv4`/`--ipv6`, port kept
from resolution), then `send_to_destinations` tries them **in turn** and stops at the first one that
answers with a challenge. It sends to that exact `SocketAddr`, not the original hostname, which the
OS could re-resolve differently from what the encrypted `dst_ip` says. Per destination:
`request_challenge` (2 attempts, 1s + 2s) then `answer_challenge` (2 attempts, 1s + 2s), then
`wait_for_result` repeats the answer every 250ms for up to 10s. No result by then is not an error
(`SendOutcome::StillRunning`), since commands may run longer on purpose (open, sleep, close).

`check_not_relayed` runs before the answer: a public IPv6 address isn't translated, so a different
address in the challenge means a relay. Private, ULA and IPv4 addresses are skipped, NAT is normal there.
A mismatch must not fall through to the next destination.

Every request gets a new counter: the server may have seen the previous one and would treat the same
counter as a replay. This can't run a command twice, because the client answers only the challenge
whose counter matches its latest request, and the server keeps one pending command per key. For the
same reason never move on to the next destination after a challenge was answered: the command may
have been executed, only the confirmation got lost. `send` fails with "may have been executed" then.

`receive` ignores everything unexpected instead of failing: anybody can send packets to the socket.

Gotchas: the counter (`<conf_dir>/counter`, seeded to `now_nanos()`) is written to disk on every
send, so the server's replay floor advances monotonically. `permissive` is inverted into the
packet's `strict` bool. IPv6 literal addresses need `[addr]:port`.
