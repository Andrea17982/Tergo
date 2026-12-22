//! Wrapper Win32 minimali, scritti a mano per evitare dipendenze esterne.
//! Tutte le chiamate sono usate in sola lettura, tranne:
//!  - `delete_file_safe` (cancella un singolo file gia' validato dal chiamante)
//!  - `Pinned::delete` (elimina l'elemento aperto, usata solo nella quarantena)
//!  - `relaunch_elevated` (riavvia l'app con UAC, su richiesta esplicita)

#![allow(non_snake_case)]
#![allow(clippy::upper_case_acronyms)]

use std::collections::HashSet;
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

type HANDLE = *mut c_void;
pub type HKEY = *mut c_void;

const INVALID_HANDLE_VALUE: HANDLE = !0usize as HANDLE;
pub const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

const DELETE: u32 = 0x0001_0000;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const FILE_SHARE_ALL: u32 = 0x7;
const FILE_SHARE_READ_WRITE: u32 = 0x3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_DISPOSITION_INFO_EX_CLASS: i32 = 21;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_DISPOSITION_INFO_CLASS: i32 = 4;

#[repr(C)]
struct ByHandleFileInformation {
    file_attributes: u32,
    creation_time: [u32; 2],
    last_access_time: [u32; 2],
    last_write_time: [u32; 2],
    volume_serial_number: u32,
    file_size_high: u32,
    file_size_low: u32,
    number_of_links: u32,
    file_index_high: u32,
    file_index_low: u32,
}

#[repr(C)]
struct FileDispositionInfo {
    delete_file: u8,
}

#[repr(C)]
struct SystemInfo {
    processor_architecture: u16,
    reserved: u16,
    page_size: u32,
    minimum_application_address: *mut c_void,
    maximum_application_address: *mut c_void,
    active_processor_mask: usize,
    number_of_processors: u32,
    processor_type: u32,
    allocation_granularity: u32,
    processor_level: u16,
    processor_revision: u16,
}

#[repr(C)]
struct MemoryStatusEx {
    length: u32,
    memory_load: u32,
    total_phys: u64,
    avail_phys: u64,
    total_page_file: u64,
    avail_page_file: u64,
    total_virtual: u64,
    avail_virtual: u64,
    avail_extended_virtual: u64,
}

#[repr(C)]
struct RtlOsVersionInfoW {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform_id: u32,
    csd_version: [u16; 128],
}

#[repr(C)]
struct ProcessEntry32W {
    size: u32,
    usage: u32,
    process_id: u32,
    default_heap_id: usize,
    module_id: u32,
    threads: u32,
    parent_process_id: u32,
    pri_class_base: i32,
    flags: u32,
    exe_file: [u16; 260],
}

#[repr(C)]
struct ServiceStatus {
    service_type: u32,
    current_state: u32,
    controls_accepted: u32,
    win32_exit_code: u32,
    service_specific_exit_code: u32,
    check_point: u32,
    wait_hint: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(
        lp_file_name: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *const c_void,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: HANDLE,
    ) -> HANDLE;
    fn SetFileInformationByHandle(
        file: HANDLE,
        info_class: i32,
        buffer: *mut c_void,
        buffer_size: u32,
    ) -> i32;
    fn GetFileInformationByHandle(file: HANDLE, info: *mut ByHandleFileInformation) -> i32;
    fn GetFinalPathNameByHandleW(file: HANDLE, path: *mut u16, size: u32, flags: u32) -> u32;
    fn CloseHandle(object: HANDLE) -> i32;
    fn GetLastError() -> u32;
    fn GetSystemInfo(info: *mut SystemInfo);
    fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> HANDLE;
    fn Process32FirstW(snapshot: HANDLE, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snapshot: HANDLE, entry: *mut ProcessEntry32W) -> i32;
    fn GetStdHandle(std_handle: u32) -> HANDLE;
    fn GetConsoleMode(handle: HANDLE, mode: *mut u32) -> i32;
    fn SetConsoleMode(handle: HANDLE, mode: u32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> HANDLE;
    fn QueryFullProcessImageNameW(
        process: HANDLE,
        flags: u32,
        exe_name: *mut u16,
        size: *mut u32,
    ) -> i32;
    fn GetLogicalDriveStringsW(buffer_length: u32, buffer: *mut u16) -> u32;
    fn GetDriveTypeW(root_path_name: *const u16) -> u32;
    fn GetFileAttributesW(file_name: *const u16) -> u32;
    fn SetFileAttributesW(file_name: *const u16, file_attributes: u32) -> i32;
    fn GetLocalTime(system_time: *mut WinSystemTime);
}

mod command;
pub use command::command;

#[repr(C)]
struct WinSystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[link(name = "ntdll")]
extern "system" {
    fn RtlGetVersion(info: *mut RtlOsVersionInfoW) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn IsUserAnAdmin() -> i32;
    fn ShellExecuteW(
        hwnd: *mut c_void,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show_cmd: i32,
    ) -> isize;
    fn SHQueryRecycleBinW(root_path: *const u16, info: *mut ShQueryRbInfo) -> i32;
    fn SHEmptyRecycleBinW(hwnd: *mut c_void, root_path: *const u16, flags: u32) -> i32;
}

#[repr(C)]
struct ShQueryRbInfo {
    cb_size: u32,
    size_bytes: i64,
    num_items: i64,
}

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        key: HKEY,
        sub_key: *const u16,
        options: u32,
        desired_access: u32,
        result: *mut HKEY,
    ) -> i32;
    fn RegCloseKey(key: HKEY) -> i32;
    fn RegQueryValueExW(
        key: HKEY,
        value_name: *const u16,
        reserved: *mut u32,
        value_type: *mut u32,
        data: *mut u8,
        data_size: *mut u32,
    ) -> i32;
    fn RegEnumKeyExW(
        key: HKEY,
        index: u32,
        name: *mut u16,
        name_size: *mut u32,
        reserved: *mut u32,
        class: *mut u16,
        class_size: *mut u32,
        last_write_time: *mut c_void,
    ) -> i32;
    fn OpenSCManagerW(machine: *const u16, database: *const u16, access: u32) -> HANDLE;
    fn OpenServiceW(manager: HANDLE, name: *const u16, access: u32) -> HANDLE;
    fn QueryServiceStatus(service: HANDLE, status: *mut ServiceStatus) -> i32;
    fn CloseServiceHandle(handle: HANDLE) -> i32;
}

pub fn hkey_local_machine() -> HKEY {
    (-2147483646isize) as HKEY
}

pub fn hkey_current_user() -> HKEY {
    (-2147483647isize) as HKEY
}

pub const KEY_READ: u32 = 0x20019;
pub const VIEW_64: u32 = 0x0100;
pub const VIEW_32: u32 = 0x0200;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Converte un percorso in UTF-16 aggiungendo il prefisso verbatim solo se serve
/// (percorsi lunghi), cosi' CreateFileW non e' limitato a MAX_PATH.
fn wide_path(path: &Path) -> Vec<u16> {
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    if units.len() < 240 || units.starts_with(&[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16])
    {
        let mut out = units;
        out.push(0);
        return out;
    }
    let mut out = Vec::with_capacity(units.len() + 8);
    if units.starts_with(&[b'\\' as u16, b'\\' as u16]) {
        out.extend("\\\\?\\UNC\\".encode_utf16());
        out.extend_from_slice(&units[2..]);
    } else {
        out.extend("\\\\?\\".encode_utf16());
        out.extend_from_slice(&units);
    }
    out.push(0);
    out
}

/// Vero per symlink, junction, mount point o qualsiasi altro reparse point.
pub fn is_reparse(meta: &fs::Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

pub fn is_user_admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    Locked,
    ReadOnly,
    Reparse,
    Missing,
    NotAFile,
    Error(u32),
}

fn map_delete_error(code: u32) -> DeleteOutcome {
    match code {
        2 | 3 => DeleteOutcome::Missing,
        5 | 32 | 33 => DeleteOutcome::Locked,
        other => DeleteOutcome::Error(other),
    }
}

/// Cancella un singolo file senza mai seguire reparse point.
///
/// - apre il file con accesso DELETE e condivisione completa: se un altro
///   processo lo tiene aperto senza condivisione di cancellazione, l'apertura
///   fallisce e il file viene saltato (`Locked`);
/// - i file in sola lettura vengono saltati (`ReadOnly`);
/// - la cancellazione viene marcata sull'handle e diventa effettiva alla
///   chiusura dello stesso;
/// - nessun `DeleteFile` cieco, nessuna ricorsione.
pub fn delete_file_safe(path: &Path) -> DeleteOutcome {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return DeleteOutcome::Missing,
        Err(e) => return DeleteOutcome::Error(e.raw_os_error().unwrap_or(0) as u32),
    };
    if is_reparse(&meta) {
        return DeleteOutcome::Reparse;
    }
    let attrs = meta.file_attributes();
    if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return DeleteOutcome::NotAFile;
    }
    if attrs & FILE_ATTRIBUTE_READONLY != 0 {
        return DeleteOutcome::ReadOnly;
    }

    let path_w = wide_path(path);
    let handle = unsafe {
        CreateFileW(
            path_w.as_ptr(),
            DELETE,
            FILE_SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return map_delete_error(unsafe { GetLastError() });
    }

    let mut info: ByHandleFileInformation = unsafe { std::mem::zeroed() };
    let info_ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    if info_ok == 0 {
        let err = unsafe { GetLastError() };
        unsafe { CloseHandle(handle) };
        return DeleteOutcome::Error(err);
    }
    if info.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        unsafe { CloseHandle(handle) };
        return DeleteOutcome::Reparse;
    }
    if info.file_attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        unsafe { CloseHandle(handle) };
        return DeleteOutcome::NotAFile;
    }
    if info.file_attributes & FILE_ATTRIBUTE_READONLY != 0 {
        unsafe { CloseHandle(handle) };
        return DeleteOutcome::ReadOnly;
    }

    let mut disposition = FileDispositionInfo { delete_file: 1 };
    let ok = unsafe {
        SetFileInformationByHandle(
            handle,
            FILE_DISPOSITION_INFO_CLASS,
            &mut disposition as *mut FileDispositionInfo as *mut c_void,
            size_of::<FileDispositionInfo>() as u32,
        )
    };
    let err = if ok == 0 { Some(unsafe { GetLastError() }) } else { None };
    unsafe { CloseHandle(handle) };

    match err {
        None => DeleteOutcome::Deleted,
        Some(code) => map_delete_error(code),
    }
}

/// File o cartella reale tenuto aperto, mai un reparse point.
///
/// Per le cartelle la condivisione di cancellazione e' negata: finche' l'oggetto
/// vive nessuno puo' rinominarle, eliminarle o sostituirle con una junction, quindi
/// i percorsi che le attraversano non cambiano destinazione. `delete` agisce
/// sull'handle, cioe' proprio sull'elemento controllato.
pub struct Pinned {
    handle: HANDLE,
    pub is_dir: bool,
    pub len: u64,
}

impl Pinned {
    pub fn open(path: &Path) -> Result<Pinned, String> {
        let path_w = wide_path(path);
        let handle = unsafe {
            CreateFileW(
                path_w.as_ptr(),
                DELETE | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(format!("non accessibile (codice {})", unsafe { GetLastError() }));
        }
        // Da qui in poi `Drop` chiude l'handle anche in caso di errore.
        let mut pinned = Pinned { handle, is_dir: false, len: 0 };
        let mut info: ByHandleFileInformation = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
            return Err(format!("attributi non leggibili (codice {})", unsafe { GetLastError() }));
        }
        if info.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("e' un collegamento verso un'altra posizione".into());
        }
        pinned.is_dir = info.file_attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        pinned.len = (u64::from(info.file_size_high) << 32) | u64::from(info.file_size_low);
        Ok(pinned)
    }

    /// Percorso reale dell'elemento aperto, dopo ogni eventuale reindirizzamento.
    pub fn final_path(&self) -> Option<PathBuf> {
        let mut buf = vec![0u16; 1024];
        loop {
            let n = unsafe { GetFinalPathNameByHandleW(self.handle, buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
            match n {
                0 => return None,
                n if n < buf.len() => return Some(PathBuf::from(String::from_utf16(&buf[..n]).ok()?)),
                n => buf.resize(n + 1, 0),
            }
        }
    }

    /// Elimina l'elemento aperto (anche in sola lettura; una cartella solo se vuota).
    pub fn delete(self) -> bool {
        // DELETE | POSIX_SEMANTICS | IGNORE_READONLY_ATTRIBUTE
        let mut flags: u32 = 0x1 | 0x2 | 0x10;
        let ok = unsafe {
            SetFileInformationByHandle(
                self.handle,
                FILE_DISPOSITION_INFO_EX_CLASS,
                &mut flags as *mut u32 as *mut c_void,
                size_of::<u32>() as u32,
            )
        };
        if ok != 0 {
            return true;
        }
        // File system senza la variante estesa (es. exFAT).
        let mut disposition = FileDispositionInfo { delete_file: 1 };
        unsafe {
            SetFileInformationByHandle(
                self.handle,
                FILE_DISPOSITION_INFO_CLASS,
                &mut disposition as *mut FileDispositionInfo as *mut c_void,
                size_of::<FileDispositionInfo>() as u32,
            ) != 0
        }
    }
}

impl Drop for Pinned {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

// ---------------------------------------------------------------------------
// Registro di sistema (sola lettura)
// ---------------------------------------------------------------------------

pub struct RegKey {
    handle: HKEY,
    view: u32,
}

impl RegKey {
    // `root` e' un HKEY predefinito (HKEY_CURRENT_USER, ...) passato a Win32:
    // non viene mai dereferenziato in Rust.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn open(root: HKEY, view: u32, subkey: &str) -> Option<RegKey> {
        let sub_w = wide(subkey);
        let mut handle: HKEY = std::ptr::null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                KEY_READ | view,
                &mut handle,
            )
        };
        if rc == 0 && !handle.is_null() {
            Some(RegKey { handle, view })
        } else {
            None
        }
    }

    pub fn subkey(&self, name: &str) -> Option<RegKey> {
        let name_w = wide(name);
        let mut handle: HKEY = std::ptr::null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                self.handle,
                name_w.as_ptr(),
                0,
                KEY_READ | self.view,
                &mut handle,
            )
        };
        if rc == 0 && !handle.is_null() {
            Some(RegKey {
                handle,
                view: self.view,
            })
        } else {
            None
        }
    }

    pub fn get_string(&self, value_name: &str) -> Option<String> {
        let name_w = wide(value_name);
        let mut value_type: u32 = 0;
        let mut size: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(
                self.handle,
                name_w.as_ptr(),
                std::ptr::null_mut(),
                &mut value_type,
                std::ptr::null_mut(),
                &mut size,
            )
        };
        // 2 = ERROR_FILE_NOT_FOUND, 234 = ERROR_MORE_DATA
        if rc != 0 && rc != 234 {
            return None;
        }
        if size == 0 || !(value_type == 1 || value_type == 2) {
            return None;
        }
        let mut buf: Vec<u16> = vec![0; (size as usize) / 2 + 2];
        let mut byte_len = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegQueryValueExW(
                self.handle,
                name_w.as_ptr(),
                std::ptr::null_mut(),
                &mut value_type,
                buf.as_mut_ptr() as *mut u8,
                &mut byte_len,
            )
        };
        if rc != 0 {
            return None;
        }
        let count = ((byte_len as usize) / 2).min(buf.len());
        buf.truncate(count);
        while buf.last() == Some(&0) {
            buf.pop();
        }
        if buf.is_empty() {
            None
        } else {
            Some(String::from_utf16_lossy(&buf))
        }
    }

    /// Legge un valore REG_DWORD (usato per lo stato di Storage Sense).
    pub fn get_u32(&self, value_name: &str) -> Option<u32> {
        let name_w = wide(value_name);
        let mut value_type: u32 = 0;
        let mut data = [0u8; 4];
        let mut size: u32 = 4;
        let rc = unsafe {
            RegQueryValueExW(
                self.handle,
                name_w.as_ptr(),
                std::ptr::null_mut(),
                &mut value_type,
                data.as_mut_ptr(),
                &mut size,
            )
        };
        if rc == 0 && value_type == 4 && size >= 4 {
            Some(u32::from_le_bytes(data))
        } else {
            None
        }
    }

    pub fn subkeys(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut index: u32 = 0;
        loop {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    self.handle,
                    index,
                    buf.as_mut_ptr(),
                    &mut len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if rc == 0 {
                names.push(String::from_utf16_lossy(&buf[..len as usize]));
                index += 1;
            } else {
                // 259 = ERROR_NO_MORE_ITEMS; qualsiasi altro errore: stop.
                break;
            }
        }
        names
    }
}

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.handle);
        }
    }
}

pub fn reg_read_string(root: HKEY, view: u32, subkey: &str, value_name: &str) -> Option<String> {
    RegKey::open(root, view, subkey).and_then(|k| k.get_string(value_name))
}

#[derive(Debug, Clone)]
pub struct OrphanEntry {
    pub name: String,
    pub location: String,
}

fn looks_like_absolute_path(text: &str) -> bool {
    let b = text.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
    {
        return true;
    }
    text.starts_with("\\\\")
}

fn collect_orphans(root: HKEY, view: u32, uninstall_path: &str, out: &mut Vec<OrphanEntry>) {
    let Some(key) = RegKey::open(root, view, uninstall_path) else {
        return;
    };
    for name in key.subkeys() {
        let Some(entry) = key.subkey(&name) else {
            continue;
        };
        let Some(display) = entry.get_string("DisplayName") else {
            continue;
        };
        let Some(location) = entry.get_string("InstallLocation") else {
            continue;
        };
        let display = display.trim().to_string();
        let location = location.trim().trim_matches('"').trim().to_string();
        if display.is_empty() || location.is_empty() || !looks_like_absolute_path(&location) {
            continue;
        }
        if !Path::new(&location).exists() {
            out.push(OrphanEntry {
                name: display,
                location,
            });
        }
    }
}

/// Cerca voci di disinstallazione il cui `InstallLocation` non esiste piu'.
/// Solo diagnostica: il registro non viene mai modificato.
pub fn find_orphan_uninstall_entries() -> Vec<OrphanEntry> {
    let mut all = Vec::new();
    let path = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    collect_orphans(hkey_current_user(), VIEW_64, path, &mut all);
    collect_orphans(hkey_local_machine(), VIEW_64, path, &mut all);
    collect_orphans(hkey_local_machine(), VIEW_32, path, &mut all);

    let mut seen = HashSet::new();
    all.retain(|item| seen.insert((item.name.to_lowercase(), item.location.to_lowercase())));
    all.sort_by_key(|item| item.name.to_lowercase());
    all
}

// ---------------------------------------------------------------------------
// Profilo macchina, processi, servizi, console
// ---------------------------------------------------------------------------

fn query_service_state(service_name: &str) -> Option<u32> {
    const SC_MANAGER_CONNECT: u32 = 0x0001;
    const SERVICE_QUERY_STATUS: u32 = 0x0004;
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return None;
        }
        let name_w = wide(service_name);
        let svc = OpenServiceW(scm, name_w.as_ptr(), SERVICE_QUERY_STATUS);
        let mut result = None;
        if !svc.is_null() {
            let mut status: ServiceStatus = std::mem::zeroed();
            if QueryServiceStatus(svc, &mut status) != 0 {
                result = Some(status.current_state);
            }
            CloseServiceHandle(svc);
        }
        CloseServiceHandle(scm);
        result
    }
}

fn service_state_label(state: Option<u32>) -> String {
    match state {
        Some(4) => "attivo".to_string(),
        Some(1) => "fermo".to_string(),
        Some(2) => "in avvio".to_string(),
        Some(3) => "in arresto".to_string(),
        Some(6) => "in pausa".to_string(),
        Some(7) => "sospeso".to_string(),
        Some(other) => format!("stato {other}"),
        None => "non disponibile".to_string(),
    }
}

/// Numero di worker I/O: dolce sul PC (max 8 thread su 32 logici), mai
/// inferiore a 2. Su una CPU a 32 thread restituisce 8.
pub fn worker_count(logical_cpus: u32) -> usize {
    ((logical_cpus / 4).clamp(2, 8)) as usize
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub os_name: String,
    pub edition: String,
    pub display_version: String,
    pub build: u32,
    pub cpu: String,
    pub logical_cpus: u32,
    pub ram_gb: f64,
    pub admin: bool,
    pub sysmain: String,
    pub workers: usize,
}

pub fn build_profile() -> Profile {
    let mut vi: RtlOsVersionInfoW = unsafe { std::mem::zeroed() };
    vi.size = size_of::<RtlOsVersionInfoW>() as u32;
    let status = unsafe { RtlGetVersion(&mut vi) };
    if status != 0 {
        vi.major = 10;
        vi.build = 0;
    }
    let os_name = if vi.build >= 22000 {
        "Windows 11"
    } else if vi.major == 10 {
        "Windows 10"
    } else {
        "Windows"
    }
    .to_string();

    let nt_key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let edition_raw = reg_read_string(hkey_local_machine(), VIEW_64, nt_key, "EditionID")
        .unwrap_or_default();
    let edition = match edition_raw.as_str() {
        "Professional" => "Pro",
        "ProfessionalWorkstation" => "Pro Workstation",
        "Enterprise" | "EnterpriseS" => "Enterprise",
        "Education" => "Education",
        "Core" => "Home",
        "CoreSingleLanguage" => "Home",
        other => other,
    }
    .to_string();
    let display_version =
        reg_read_string(hkey_local_machine(), VIEW_64, nt_key, "DisplayVersion")
            .or_else(|| reg_read_string(hkey_local_machine(), VIEW_64, nt_key, "ReleaseId"))
            .unwrap_or_default();

    let cpu = reg_read_string(
        hkey_local_machine(),
        VIEW_64,
        r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
        "ProcessorNameString",
    )
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| "CPU non identificata".to_string());

    let mut sys: SystemInfo = unsafe { std::mem::zeroed() };
    unsafe { GetSystemInfo(&mut sys) };
    let logical_cpus = sys.number_of_processors.max(1);
    let mut mem: MemoryStatusEx = unsafe { std::mem::zeroed() };
    mem.length = size_of::<MemoryStatusEx>() as u32;
    let ram_gb = if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 {
        (mem.total_phys as f64) / (1024.0 * 1024.0 * 1024.0)
    } else {
        0.0
    };

    Profile {
        os_name,
        edition,
        display_version,
        build: vi.build,
        cpu,
        logical_cpus,
        ram_gb,
        admin: is_user_admin(),
        sysmain: service_state_label(query_service_state("SysMain")),
        workers: worker_count(logical_cpus),
    }
}

/// Elenco di (nome processo, percorso eseguibile) per i processi accessibili.
/// `None` se lo snapshot dei processi fallisce.
pub fn running_process_paths() -> Option<Vec<(String, PathBuf)>> {
    const TH32CS_SNAPPROCESS: u32 = 0x2;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return None;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.size = size_of::<ProcessEntry32W>() as u32;
        let mut result = Vec::new();
        let mut ok = Process32FirstW(snapshot, &mut entry) != 0;
        while ok {
            let len = entry
                .exe_file
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.exe_file.len());
            let name = if len > 0 {
                String::from_utf16_lossy(&entry.exe_file[..len])
            } else {
                String::new()
            };
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.process_id);
            if !process.is_null() {
                let mut buf = vec![0u16; 4096];
                let mut buf_len = buf.len() as u32;
                if QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut buf_len) != 0 {
                    let path = String::from_utf16_lossy(&buf[..buf_len as usize]);
                    if !name.is_empty() {
                        result.push((name, PathBuf::from(path)));
                    }
                }
                CloseHandle(process);
            }
            ok = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        Some(result)
    }
}

/// Elenco di (PID, nome processo) per i processi dello snapshot.
/// `None` se lo snapshot dei processi fallisce.
pub fn running_process_ids() -> Option<Vec<(u32, String)>> {
    const TH32CS_SNAPPROCESS: u32 = 0x2;
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return None;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.size = size_of::<ProcessEntry32W>() as u32;
        let mut result = Vec::new();
        let mut ok = Process32FirstW(snapshot, &mut entry) != 0;
        while ok {
            let len = entry
                .exe_file
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.exe_file.len());
            if len > 0 {
                let name = String::from_utf16_lossy(&entry.exe_file[..len]);
                result.push((entry.process_id, name));
            }
            ok = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        Some(result)
    }
}

/// Radici delle unita' locali fisse (es. `C:\`, `M:\`). Esclude rete e rimovibili.
pub fn fixed_drive_roots() -> Vec<PathBuf> {
    const DRIVE_FIXED: u32 = 3;
    let mut buf = [0u16; 260];
    let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
    if len == 0 || len > buf.len() {
        return Vec::new();
    }
    let mut roots = Vec::new();
    let mut start = 0usize;
    for i in 0..len {
        if buf[i] == 0 {
            if i > start {
                let root = &buf[start..=i];
                if unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_FIXED {
                    roots.push(PathBuf::from(String::from_utf16_lossy(&buf[start..i])));
                }
            }
            start = i + 1;
        }
    }
    roots
}

/// Timestamp locale compatto `YYYYMMDD-HHMMSS`, usato per i lotti di quarantena.
pub fn local_timestamp_compact() -> String {
    let mut st: WinSystemTime = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        st.year, st.month, st.day, st.hour, st.minute, st.second
    )
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RecycleBinInfo {
    pub bytes: u64,
    pub items: u64,
}

/// Dimensione e numero di elementi del Cestino sulle unità fisse, via API Shell.
pub fn recycle_bin_info() -> RecycleBinInfo {
    let mut total = RecycleBinInfo::default();
    for root in fixed_drive_roots() {
        let root_w = wide_path(&root);
        let mut info = ShQueryRbInfo {
            cb_size: size_of::<ShQueryRbInfo>() as u32,
            size_bytes: 0,
            num_items: 0,
        };
        let hr = unsafe { SHQueryRecycleBinW(root_w.as_ptr(), &mut info) };
        if hr == 0 && info.size_bytes > 0 && info.num_items > 0 {
            total.bytes += info.size_bytes as u64;
            total.items += info.num_items as u64;
        }
    }
    total
}

/// Svuota il Cestino su tutte le unità senza prompt, suoni o finestra di progresso.
/// Usare solo dopo conferma esplicita dell'utente.
pub fn empty_recycle_bin() -> Result<(), i32> {
    const SHERB_NOCONFIRMATION: u32 = 0x1;
    const SHERB_NOPROGRESSUI: u32 = 0x2;
    const SHERB_NOSOUND: u32 = 0x4;
    let hr = unsafe {
        SHEmptyRecycleBinW(
            std::ptr::null_mut(),
            std::ptr::null(),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
        )
    };
    if hr == 0 {
        Ok(())
    } else {
        Err(hr)
    }
}

/// Vero se un processo con questo PID esiste ancora (accesso negato = esiste).
pub fn process_is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let handle = OpenProcess(0x1000, 0, pid);
        if !handle.is_null() {
            CloseHandle(handle);
            true
        } else {
            GetLastError() == 5
        }
    }
}

/// Rimuove l'attributo sola lettura da un file regolare non-reparse.
/// Usato nella quarantena dell'app e (solo con conferma esplicita) in `devcache`.
pub fn clear_readonly(path: &Path) -> bool {
    const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
    let path_w = wide_path(path);
    unsafe {
        let attrs = GetFileAttributesW(path_w.as_ptr());
        if attrs == INVALID_FILE_ATTRIBUTES {
            return false;
        }
        if attrs & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0 {
            return false;
        }
        if attrs & FILE_ATTRIBUTE_READONLY == 0 {
            return true;
        }
        SetFileAttributesW(path_w.as_ptr(), attrs & !FILE_ATTRIBUTE_READONLY) != 0
    }
}

/// Apre una URI o risorsa Shell (es. `ms-settings:storagepolicies`) con
/// l'handler ufficiale di Windows. Non modifica registro o file.
pub fn open_shell_uri(uri: &str) -> Result<(), isize> {
    let verb = wide("open");
    let target = wide(uri);
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    if rc > 32 {
        Ok(())
    } else {
        Err(rc)
    }
}

/// Elenco dei nomi processo in minuscolo. `None` se lo snapshot fallisce:
/// in tal caso il chiamante tratta le cache browser come non sicure da pulire.
pub fn running_processes() -> Option<HashSet<String>> {
    const TH32CS_SNAPPROCESS: u32 = 0x2;
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return None;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.size = size_of::<ProcessEntry32W>() as u32;
        let mut set = HashSet::new();
        let mut ok = Process32FirstW(snapshot, &mut entry) != 0;
        while ok {
            let len = entry
                .exe_file
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.exe_file.len());
            if len > 0 {
                let name = String::from_utf16_lossy(&entry.exe_file[..len]);
                set.insert(name.to_lowercase());
            }
            ok = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        Some(set)
    }
}

/// Abilita i colori ANSI solo se stdout e' una console reale.
pub fn enable_virtual_terminal() -> bool {
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut mode: u32 = 0;
        if GetConsoleMode(handle, &mut mode) == 0 {
            return false;
        }
        SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

/// Rilancia questo eseguibile con privilegi elevati (prompt UAC) e parametri.
/// Usato solo dopo una richiesta esplicita dell'utente.
pub fn relaunch_elevated_with(parameters: &str) -> Result<(), isize> {
    let exe = std::env::current_exe().map_err(|_| 2isize)?;
    let verb = wide("runas");
    let file = wide_path(&exe);
    let params = wide(parameters);
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    if rc > 32 {
        Ok(())
    } else {
        Err(rc)
    }
}

/// Rilancia questo eseguibile con privilegi elevati (prompt UAC) in modalità menu.
pub fn relaunch_elevated() -> Result<(), isize> {
    relaunch_elevated_with("--elevated")
}
