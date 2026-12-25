//! Scanning, disk model and statistics for DiskSpaceMonitor.
//!
//! This crate never talks to the operating system. Everything it needs comes through the
//! traits in [`platform`], so failures can be simulated in tests.
#![forbid(unsafe_code)]

pub mod cleanup;
pub mod compare;
pub mod copy;
pub mod duplicates;
pub mod exclude;
pub mod export;
pub mod fast;
pub mod filter;
pub mod finds;
pub mod log;
pub mod manifest;
pub mod ntfs;
pub mod path;
pub mod platform;
pub mod protect;
pub mod restore;
pub mod saved;
pub mod scan;
pub mod settings;
pub mod stats;
pub mod tree;
pub mod treemap;
