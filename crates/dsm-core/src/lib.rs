//! Scanning, disk model and statistics for DiskSpaceMonitor.
//!
//! This crate never talks to the operating system. Everything it needs comes through the
//! traits in [`platform`], so failures can be simulated in tests.
#![forbid(unsafe_code)]

pub mod exclude;
pub mod export;
pub mod filter;
pub mod path;
pub mod platform;
pub mod scan;
pub mod stats;
pub mod tree;
pub mod treemap;
