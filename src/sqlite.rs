//! Read a bounded snapshot, never pass a user path or user SQL to Windows SQLite.
use crate::grounding::Catalog;
use std::{
    ffi::{c_char, c_void, CStr},
    ptr::{null, null_mut},
    slice, str,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

type Handle = *mut c_void;
type Callback = unsafe extern "C" fn(Handle, i32, *mut *mut c_char, *mut *mut c_char) -> i32;
type Deserialize = unsafe extern "C" fn(Handle, *const c_char, *mut u8, i64, i64, u32) -> i32;
const SQLITE_ROW: i32 = 100;
const SQLITE_DONE: i32 = 101;

#[link(name = "winsqlite3", kind = "raw-dylib")]
extern "C" {
    fn sqlite3_open_v2(path: *const c_char, db: *mut Handle, flags: i32, vfs: *const c_char)
        -> i32;
    fn sqlite3_close(db: Handle) -> i32;
    fn sqlite3_limit(db: Handle, id: i32, value: i32) -> i32;
    fn sqlite3_exec(
        db: Handle,
        sql: *const c_char,
        cb: Option<Callback>,
        arg: Handle,
        error: *mut *mut c_char,
    ) -> i32;
    fn sqlite3_prepare_v2(
        db: Handle,
        sql: *const c_char,
        len: i32,
        stmt: *mut Handle,
        tail: *mut *const c_char,
    ) -> i32;
    fn sqlite3_step(stmt: Handle) -> i32;
    fn sqlite3_column_type(stmt: Handle, col: i32) -> i32;
    fn sqlite3_column_text(stmt: Handle, col: i32) -> *const u8;
    fn sqlite3_column_bytes(stmt: Handle, col: i32) -> i32;
    fn sqlite3_finalize(stmt: Handle) -> i32;
}

struct Database(Handle);
struct Statement(Handle);
impl Drop for Database {
    fn drop(&mut self) {
        unsafe {
            sqlite3_close(self.0);
        }
    }
}
impl Drop for Statement {
    fn drop(&mut self) {
        unsafe {
            sqlite3_finalize(self.0);
        }
    }
}

const SCHEMA: &str = "Expected a SQLite directory table with text columns kind, name, aliases";

impl Database {
    fn exec(&self, sql: &CStr) -> Result<(), String> {
        let status = unsafe { sqlite3_exec(self.0, sql.as_ptr(), None, null_mut(), null_mut()) };
        if status != 0 {
            return Err(format!("SQLite setup failed ({status})"));
        }
        Ok(())
    }

    fn prepare(&self, sql: &CStr) -> Result<Statement, String> {
        let mut stmt = null_mut();
        if unsafe { sqlite3_prepare_v2(self.0, sql.as_ptr(), -1, &mut stmt, null_mut()) } != 0 {
            return Err(SCHEMA.into());
        }
        Ok(Statement(stmt))
    }
}

impl Statement {
    fn row(&self) -> Result<[String; 3], String> {
        Ok([self.text(0)?, self.text(1)?, self.text(2)?])
    }

    fn text(&self, col: i32) -> Result<String, String> {
        unsafe {
            match sqlite3_column_type(self.0, col) {
                5 if col == 2 => return Ok(String::new()), // NULL aliases
                3 => {}
                _ => return Err(SCHEMA.into()),
            }
            let data = sqlite3_column_text(self.0, col);
            if data.is_null() {
                return Err("Cannot read SQLite text".into());
            }
            let len = sqlite3_column_bytes(self.0, col) as usize;
            let bytes = slice::from_raw_parts(data, len);
            str::from_utf8(bytes)
                .map(str::to_owned)
                .map_err(|_| "Invalid UTF-8 in directory".into())
        }
    }
}

pub fn catalog(snapshot: &mut [u8]) -> Result<Catalog, String> {
    if !snapshot.starts_with(b"SQLite format 3\0") || snapshot.get(18..20) != Some(&[1, 1]) {
        return Err("Use a closed SQLite snapshot in DELETE journal mode, not WAL".into());
    }
    unsafe {
        // Older Windows versions can still run the app and import CSV.
        let dll = GetModuleHandleW(windows_sys::core::w!("winsqlite3.dll"));
        let proc = GetProcAddress(dll, c"sqlite3_deserialize".as_ptr().cast())
            .ok_or("This Windows SQLite version lacks snapshot support. Use CSV instead.")?;
        let deserialize: Deserialize = std::mem::transmute(proc);
        let mut db = Database(null_mut());
        const SQLITE_OPEN_READONLY: i32 = 1;
        const SQLITE_DESERIALIZE_READONLY: u32 = 4;
        let len = snapshot.len() as i64;
        // SQLite borrows this buffer until the statement and database drop, in that order.
        if sqlite3_open_v2(
            c":memory:".as_ptr(),
            &mut db.0,
            SQLITE_OPEN_READONLY,
            null(),
        ) != 0
            || deserialize(
                db.0,
                c"main".as_ptr(),
                snapshot.as_mut_ptr(),
                len,
                len,
                SQLITE_DESERIALIZE_READONLY,
            ) != 0
        {
            return Err("Cannot open read-only SQLite snapshot".into());
        }
        sqlite3_limit(db.0, 0, 65536); // SQLITE_LIMIT_LENGTH
        db.exec(c"PRAGMA temp_store=MEMORY; PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
        let schema = db.prepare(c"SELECT 1 FROM sqlite_master WHERE type='table' AND name='directory' COLLATE NOCASE AND rootpage>0")?;
        if sqlite3_step(schema.0) != SQLITE_ROW {
            return Err(SCHEMA.into());
        }
        let stmt = db.prepare(c"SELECT kind,name,aliases FROM main.directory")?;
        Catalog::from_rows(std::iter::from_fn(|| match sqlite3_step(stmt.0) {
            SQLITE_ROW => Some(stmt.row()),
            SQLITE_DONE => None,
            status => Some(Err(format!("Cannot read SQLite directory ({status})"))),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{conversation::load_directory, grounding::Kind};
    use std::{ffi::CString, fs};

    #[test]
    fn local_snapshot_matches_csv_without_modifying_the_database_or_creating_sidecars() {
        let folder = std::env::temp_dir().join(format!("tinyasr-sqlite-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let path = folder.join("sample #1.SQLite3");
        let filename = CString::new(path.to_str().unwrap()).unwrap();
        let mut db = Database(null_mut());
        assert_eq!(
            unsafe { sqlite3_open_v2(filename.as_ptr(), &mut db.0, 6, null()) },
            0
        );
        db.exec(
            c"CREATE TABLE directory(kind TEXT,name TEXT,aliases TEXT);
            INSERT INTO directory VALUES ('drug','Velunexa','vel you nexa|velun eksa'),
            ('physician','Dr. Mira Lendell',NULL)",
        )
        .unwrap();
        drop(db);
        let before = fs::read(&path).unwrap();
        let index = load_directory(&path).unwrap();
        assert_eq!(index.search("Mira", Kind::Physician, 1), [1]);
        assert_eq!(index.suggest("vel you nexa", &[])[0].candidates, [0]);
        assert_eq!(index.suggest("Valenix", &[])[0].candidates, [0]);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        let journal = folder.join("sample #1.SQLite3-wal");
        fs::write(&journal, b"busy").unwrap();
        assert!(load_directory(&path).is_err());
        fs::remove_file(journal).unwrap();
        let mut db = Database(null_mut());
        assert_eq!(
            unsafe { sqlite3_open_v2(filename.as_ptr(), &mut db.0, 2, null()) },
            0
        );
        db.exec(c"INSERT INTO directory VALUES ('drug','Velunexa',NULL)")
            .unwrap();
        drop(db);
        assert!(load_directory(&path).unwrap_err().contains("duplicate"));
        let mut db = Database(null_mut());
        assert_eq!(
            unsafe { sqlite3_open_v2(filename.as_ptr(), &mut db.0, 2, null()) },
            0
        );
        db.exec(c"DROP TABLE directory; CREATE VIEW directory AS SELECT 'drug' AS kind,'X' AS name,NULL AS aliases").unwrap();
        drop(db);
        assert_eq!(load_directory(&path).unwrap_err(), SCHEMA);
        fs::remove_file(path).unwrap();
        fs::remove_dir(folder).unwrap();
    }
}
