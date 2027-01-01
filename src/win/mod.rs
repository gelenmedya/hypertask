//! Windows-specific system access. Every function here may block on the system, so callers run
//! them off the UI thread (see `crate::blocking`).

pub mod appinfo;
pub mod connections;
pub mod elevate;
pub mod filelock;
pub mod hwinfo;
pub mod icons;
pub mod netetw;
pub mod pdh;
pub mod power;
pub mod process;
pub mod registry;
pub mod replace;
pub mod services;
pub mod shell;
pub mod shortcut;
pub mod sensors;
pub mod single;
pub mod startup;
pub mod sysproc;
pub mod tray;
pub mod usb;
pub mod wait_chain;
