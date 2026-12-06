//! Bulk-ported rtl_433 device decoders.
//!
//! Each `batchNN` module owns a self-contained group of device functions and
//! exports registry entries. Keeping the ports in batches keeps integration
//! mechanical: adding a batch is one `pub mod` line plus its entries in
//! [`entries`].

use super::Protocol;

pub mod batch01;
pub mod batch02;
pub mod batch03;
pub mod batch04;
pub mod batch05;
pub mod batch06;
pub mod batch07;
pub mod batch08;
pub mod batch09;
pub mod batch10;
pub mod batch11;
pub mod batch12;
pub mod batch13;
pub mod batch14;
pub mod batch15;
pub mod batch16;
pub mod batch17;
pub mod batch18;
pub mod batch19;
pub mod batch20;
pub mod batch21;
pub mod batch22;
pub mod batch23;
pub mod batch24;
pub mod batch25;
pub mod batch26;
pub mod batch27;
pub mod batch28;
pub mod batch29;
pub mod batch30;
pub mod batch31;
pub mod batch32;
pub mod batch33;
pub mod batch34;
pub mod batch35;
pub mod batch41;
pub mod support;

/// Every bulk-ported protocol entry.
pub fn entries() -> Vec<Protocol> {
    let mut entries = Vec::new();
    entries.extend(batch01::entries());
    entries.extend(batch02::entries());
    entries.extend(batch03::entries());
    entries.extend(batch04::entries());
    entries.extend(batch05::entries());
    entries.extend(batch06::entries());
    entries.extend(batch07::entries());
    entries.extend(batch08::entries());
    entries.extend(batch09::entries());
    entries.extend(batch10::entries());
    entries.extend(batch11::entries());
    entries.extend(batch12::entries());
    entries.extend(batch13::entries());
    entries.extend(batch14::entries());
    entries.extend(batch15::entries());
    entries.extend(batch16::entries());
    entries.extend(batch17::entries());
    entries.extend(batch18::entries());
    entries.extend(batch19::entries());
    entries.extend(batch20::entries());
    entries.extend(batch21::entries());
    entries.extend(batch22::entries());
    entries.extend(batch23::entries());
    entries.extend(batch24::entries());
    entries.extend(batch25::entries());
    entries.extend(batch26::entries());
    entries.extend(batch27::entries());
    entries.extend(batch28::entries());
    entries.extend(batch29::entries());
    entries.extend(batch30::entries());
    entries.extend(batch31::entries());
    entries.extend(batch32::entries());
    entries.extend(batch33::entries());
    entries.extend(batch34::entries());
    entries.extend(batch35::entries());
    entries.extend(batch41::entries());
    entries
}
