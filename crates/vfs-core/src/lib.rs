//! Virtual paths, mount rules and application boundaries for Asset Hub's VFS.

pub mod application;
pub mod domain;
pub mod infrastructure;
pub mod resolve;

#[cfg(test)]
extern crate self as vfs_core;

#[cfg(feature = "testing")]
pub mod testing;
