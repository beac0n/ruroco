# src/common/protocol/

Wire protocol. **Do not change sizes without understanding the full impact.** `parser.rs` =
encode/decode (prepends/strips the key_id, calls crypto), `serialization.rs` = IP encoding,
`client_data.rs` = the plaintext of the request, `handshake.rs` = the plaintext of the messages
after it, `constants.rs` = sizes and message types.

Sizes (`constants.rs`):
- `MSG_SIZE` = 94 = `KEY_ID_SIZE`(8) + `CIPHERTEXT_SIZE`(86)
- `CIPHERTEXT_SIZE`(86) = IV(12) + GCM tag(16) + `PLAINTEXT_SIZE`(58)

`ClientData` plaintext layout (58 bytes, big-endian): version `u8` [0], cmd_hash `u64` [1:9],
counter `u128` [9:25], strict `bool` [25], src_ip [26:42], dst_ip [42:58]. The version byte is
`PROTOCOL_VERSION` (currently 0x20); it lives inside the authenticated plaintext, so `deserialize`
rejects any unknown version after the GCM tag check. Bump `PROTOCOL_VERSION` on any incompatible
plaintext/framing change. IPs are always 16 bytes (`serialize_ip` maps IPv4 to IPv6-mapped; a
src_ip of all-zeros decodes to `None`). `is_source_ip_invalid` only rejects when `strict` is set
and a sent src_ip mismatches the real packet source.

`Handshake` plaintext layout (58 bytes): type `u8` [0] (`CHALLENGE` 0x21 server to client, `ANSWER`
0x22 client to server, `ACCEPTED` 0x23 and `FINISHED` 0x24 server to client), counter of the request [1:17], nonce
[17:33], client IP as seen by the server [33:49], `CommandResult` [49] (only `FINISHED`), zeros [50:58]. Byte 0 separates the types, so a
message can't be reflected as another one. Bump the high nibble of all five together.
