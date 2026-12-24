//! PRS: Secpar Stream protocol (docs/stream-protocol.md): header, crypto, FEC, framing.

pub mod camera;
pub mod crypt;
pub mod fec;
pub mod frame;
mod gf;
pub mod header;
pub mod nack;
pub mod picture;
pub mod sound;
pub mod timing;
pub mod delay;
pub mod uplink;

pub use crypt::{Crypt, Dir};
pub use header::{Header, Type};

/// Bytes of plaintext in one data or parity shard.
pub const SHARD: usize = 1152;
/// Largest plaintext in one packet (1200 − 16 header − 16 tag).
pub const MAX_PLAIN: usize = 1168;

#[cfg(test)]
mod vectors;
