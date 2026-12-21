//! Wrapper minimale e senza dipendenze su `winsqlite3.dll` (incluso in Windows
//! 10/11), caricato dinamicamente. Usato solo per:
//!  - lettura in sola lettura del DB di OpenCode e di Lumen (elenco sessioni);
//!  - scrittura del DB di Lumen solo con app chiusa (elimina sessione, cascade
//!    come fa l'app).
//!
//! Le operazioni su OpenCode passano dall'API ufficiale del server; qui si legge
//! solo per enumerare.

use std::ffi::{c_char, c_int, c_void, CString};
use std::path::Path;

type Sqlite3 = *mut c_void;
type Stmt = *mut c_void;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
}

type FnOpen = unsafe extern "system" fn(*const c_char, *mut Sqlite3, c_int, *const c_void) -> c_int;
type FnClose = unsafe extern "system" fn(Sqlite3) -> c_int;
type FnPrepare = unsafe extern "system" fn(
    Sqlite3,
    *const c_char,
    c_int,
    *mut Stmt,
    *mut *const c_char,
) -> c_int;
type FnStep = unsafe extern "system" fn(Stmt) -> c_int;
type FnFinalize = unsafe extern "system" fn(Stmt) -> c_int;
type FnColumnCount = unsafe extern "system" fn(Stmt) -> c_int;
type FnColType = unsafe extern "system" fn(Stmt, c_int) -> c_int;
type FnColText = unsafe extern "system" fn(Stmt, c_int) -> *const u8;
type FnColBytes = unsafe extern "system" fn(Stmt, c_int) -> c_int;
type FnColInt64 = unsafe extern "system" fn(Stmt, c_int) -> i64;
type FnExec = unsafe extern "system" fn(
    Sqlite3,
    *const c_char,
    *const c_void,
    *const c_void,
    *mut *mut c_char,
) -> c_int;
type FnBusy = unsafe extern "system" fn(Sqlite3, c_int) -> c_int;

struct Api {
    lib: *mut c_void,
    open: FnOpen,
    close: FnClose,
    prepare: FnPrepare,
    step: FnStep,
    finalize: FnFinalize,
    column_count: FnColumnCount,
    col_type: FnColType,
    col_text: FnColText,
    col_bytes: FnColBytes,
    col_int64: FnColInt64,
    exec: FnExec,
    busy: FnBusy,
}

impl Drop for Api {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.lib);
        }
    }
}

unsafe fn sym<T: Copy>(lib: *mut c_void, name: &str) -> Option<T> {
    let c = CString::new(name).ok()?;
    let ptr = unsafe { GetProcAddress(lib, c.as_ptr()) };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy::<*const c_void, T>(&ptr) })
    }
}

fn load_api() -> Option<Api> {
    let dll: Vec<u16> = "winsqlite3.dll\0".encode_utf16().collect();
    let lib = unsafe { LoadLibraryW(dll.as_ptr()) };
    if lib.is_null() {
        return None;
    }
    let api = unsafe {
        Api {
            lib,
            open: sym(lib, "sqlite3_open_v2")?,
            close: sym(lib, "sqlite3_close")?,
            prepare: sym(lib, "sqlite3_prepare_v2")?,
            step: sym(lib, "sqlite3_step")?,
            finalize: sym(lib, "sqlite3_finalize")?,
            column_count: sym(lib, "sqlite3_column_count")?,
            col_type: sym(lib, "sqlite3_column_type")?,
            col_text: sym(lib, "sqlite3_column_text")?,
            col_bytes: sym(lib, "sqlite3_column_bytes")?,
            col_int64: sym(lib, "sqlite3_column_int64")?,
            exec: sym(lib, "sqlite3_exec")?,
            busy: sym(lib, "sqlite3_busy_timeout")?,
        }
    };
    Some(api)
}

pub enum Value {
    Null,
    Int(i64),
    Text(String),
}

impl Value {
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            Value::Text(t) => t.parse().ok(),
            Value::Null => None,
        }
    }
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(t) => Some(t),
            _ => None,
        }
    }
}

pub struct Sqlite {
    api: Api,
    db: Sqlite3,
}

impl Sqlite {
    pub fn open_readonly(path: &Path) -> Option<Sqlite> {
        Self::open_flags(path, 1) // SQLITE_OPEN_READONLY
    }

    pub fn open_readwrite(path: &Path) -> Option<Sqlite> {
        Self::open_flags(path, 2) // SQLITE_OPEN_READWRITE
    }

    #[cfg(test)]
    pub fn open_create(path: &Path) -> Option<Sqlite> {
        Self::open_flags(path, 6) // SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE
    }

    fn open_flags(path: &Path, flags: c_int) -> Option<Sqlite> {
        let api = load_api()?;
        let cpath = CString::new(path.to_string_lossy().as_bytes()).ok()?;
        let mut db: Sqlite3 = std::ptr::null_mut();
        let rc = unsafe { (api.open)(cpath.as_ptr(), &mut db, flags, std::ptr::null()) };
        if rc != 0 || db.is_null() {
            if !db.is_null() {
                unsafe {
                    (api.close)(db);
                }
            }
            return None;
        }
        unsafe {
            (api.busy)(db, 1500);
        }
        Some(Sqlite { api, db })
    }

    pub fn query(&self, sql: &str) -> Option<Vec<Vec<Value>>> {
        let csql = CString::new(sql).ok()?;
        let mut stmt: Stmt = std::ptr::null_mut();
        let rc = unsafe {
            (self.api.prepare)(self.db, csql.as_ptr(), -1, &mut stmt, std::ptr::null_mut())
        };
        if rc != 0 || stmt.is_null() {
            return None;
        }
        let columns = unsafe { (self.api.column_count)(stmt) }.max(0) as usize;
        let mut rows = Vec::new();
        loop {
            let step = unsafe { (self.api.step)(stmt) };
            if step == 100 {
                let mut row = Vec::with_capacity(columns);
                for col in 0..columns {
                    let col = col as c_int;
                    let ty = unsafe { (self.api.col_type)(stmt, col) };
                    match ty {
                        1 => row.push(Value::Int(unsafe { (self.api.col_int64)(stmt, col) })),
                        3 => {
                            let len = unsafe { (self.api.col_bytes)(stmt, col) }.max(0) as usize;
                            let ptr = unsafe { (self.api.col_text)(stmt, col) };
                            if ptr.is_null() {
                                row.push(Value::Null);
                            } else {
                                let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
                                row.push(Value::Text(String::from_utf8_lossy(bytes).into_owned()));
                            }
                        }
                        _ => row.push(Value::Null),
                    }
                }
                rows.push(row);
            } else {
                break;
            }
        }
        unsafe {
            (self.api.finalize)(stmt);
        }
        Some(rows)
    }

    pub fn exec(&self, sql: &str) -> Option<()> {
        let csql = CString::new(sql).ok()?;
        let rc = unsafe {
            (self.api.exec)(
                self.db,
                csql.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        if rc == 0 {
            Some(())
        } else {
            None
        }
    }
}

impl Drop for Sqlite {
    fn drop(&mut self) {
        unsafe {
            (self.api.close)(self.db);
        }
    }
}
