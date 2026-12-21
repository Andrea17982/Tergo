//! SlimClean: motore di pulizia, sessioni AI, quarantena e UI console.
//!
//! La UI nativa GPU (GPUI) e' nel binario opzionale `slimclean-gui`
//! (`--features gui`); il binario `slimclean` resta senza dipendenze.

pub mod cleaner;
pub mod diskcleanup;
pub mod orphans;
pub mod sessions;
pub mod sqlite;
pub mod ui;
pub mod win;
