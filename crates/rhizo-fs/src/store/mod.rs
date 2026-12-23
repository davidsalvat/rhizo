//! Volumes: trees of files on a disk (change `add-volumes`).
//!
//! Nothing here touches a device or reads a clock: blocks go in and out as
//! bytes, and the CRC-32C is the caller's function.

pub mod format;
