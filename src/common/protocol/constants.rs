/// Wire protocol version, carried as the first byte of the client's request (authenticated).
/// Bump this and the message types below whenever a layout or the framing changes incompatibly.
pub(crate) const PROTOCOL_VERSION: u8 = 0x20;
pub(crate) const CHALLENGE: u8 = 0x21;
pub(crate) const ANSWER: u8 = 0x22;
pub(crate) const ACCEPTED: u8 = 0x23;
pub(crate) const FINISHED: u8 = 0x24;
pub(crate) const NONCE_SIZE: usize = 16;

pub(crate) const PLAINTEXT_SIZE: usize = 58;
pub(crate) const CIPHERTEXT_SIZE: usize = 86;
pub(crate) const KEY_ID_SIZE: usize = 8;
pub(crate) const MSG_SIZE: usize = KEY_ID_SIZE + CIPHERTEXT_SIZE;
