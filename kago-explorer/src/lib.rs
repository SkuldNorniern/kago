//! one entry in the Windows 11 Explorer right-click menu, for a kago
//! install. Explorer loads this dll through dllhost; the entry's title,
//! icon and program come from `explorer-menu.cfg` beside it, written by the
//! install:
//!
//! ```text
//! clsid=6a1f6b13-3b82-48a1-9e06-7bb0a6d0bffd
//! title=Open with Ligase
//! program=C:\Users\me\AppData\Local\Programs\Ligase\ligase.exe
//! icon=C:\Users\me\AppData\Local\Programs\Ligase\ligase.exe,0
//! arg=%1
//! ```
//!
//! `%1` in an `arg` is the clicked folder or file; each one picked starts
//! the program once.

// COM exports are named in no .def file; the linker's note on that is noise
#![allow(linker_messages)]

mod config;

pub use config::{Config, FILE_NAME};

#[cfg(windows)]
// the `implement` macro's own code trips these two
#[allow(clippy::ref_as_ptr, clippy::inline_always)]
mod com;
