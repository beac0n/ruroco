#[cfg(any(feature = "with-client", feature = "with-server"))]
pub(crate) mod client_data;
#[cfg(any(feature = "with-client", feature = "with-server"))]
pub(crate) mod constants;
#[cfg(any(feature = "with-client", feature = "with-server"))]
pub(crate) mod handshake;
#[cfg(any(feature = "with-client", feature = "with-server"))]
pub(crate) mod parser;
pub(crate) mod serialization;

#[cfg(any(feature = "with-client", feature = "with-server"))]
pub(crate) use constants::{
    ACCEPTED, ANSWER, CHALLENGE, CIPHERTEXT_SIZE, FINISHED, KEY_ID_SIZE, MSG_SIZE, NONCE_SIZE,
    PLAINTEXT_SIZE, PROTOCOL_VERSION,
};
