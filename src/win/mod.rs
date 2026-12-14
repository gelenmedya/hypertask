//! Windows-specific system access. Every function here may block on the system, so callers run
//! them off the UI thread (see `crate::blocking`).

pub mod appinfo;
pub mod connections;
pub mod hwinfo;
pub mod icons;
pub mod netetw;
pub mod pdh;
pub mod process;
pub mod registry;
pub mod services;
pub mod shell;
pub mod shortcut;
pub mod single;
pub mod sysproc;
