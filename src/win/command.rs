#[link(name = "kernel32")]
extern "system" {
    fn GetConsoleWindow() -> *mut std::ffi::c_void;
}

/// `CREATE_NO_WINDOW`: il processo figlio riceve una console nascosta.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Prepara un comando esterno (git, opencode, docker, DISM, PowerShell...).
///
/// Da un processo senza console (la GUI `tergo-gui.exe`) Windows aprirebbe una
/// nuova finestra di terminale per ogni programma console avviato, visibile
/// come un lampeggio durante l'analisi: in quel caso il figlio parte con una
/// console nascosta. Da `tergo.exe` la console viene ereditata come prima, cosi'
/// l'output di DISM o Docker resta visibile nel terminale.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new(program);
    // SAFETY: GetConsoleWindow non ha precondizioni e restituisce null senza console.
    if unsafe { GetConsoleWindow() }.is_null() {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}
