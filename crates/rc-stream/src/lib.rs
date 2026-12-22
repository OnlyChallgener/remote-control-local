//! Transport logic for the video stream, kept free of I/O so it can be unit tested:
//! - [`wire`]: datagram layout.
//! - [`fec`]: split a frame into shards plus Reed-Solomon parity, and put it back together.
//! - [`ledger`]: per-direction byte budgeting, repair evidence and deadline admission.

pub mod fec;
pub mod ledger;
pub mod wire;
