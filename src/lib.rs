//! Tergo: motore di pulizia, sessioni AI, quarantena e UI console.
//!
//! La UI nativa GPU (rust-glass) e' nel binario opzionale `tergo-gui`
//! (`--features gui`); il binario `tergo` resta senza dipendenze.

pub mod cleaner;
pub mod diskcleanup;
pub mod orphans;
pub mod sessions;
pub mod space;
pub mod sqlite;
pub mod ui;
pub mod win;
