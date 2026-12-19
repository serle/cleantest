//! The installed SQLite under two threads on one connection, whose SQL function makes world
//! calls under SQLite's own lock: without the door every seed would hang.

use core::{
    ffi::{CStr, c_char, c_int, c_void},
    num::NonZeroI32,
    ptr,
};
use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Mutex, PoisonError},
};

use cleantest::{RealClockScenario, RealClockWorld, prelude::*};
use worldports::{ByCode, Call, Code, LibraryCall, Timestamp, prelude::*};

use super::symbol;

const FILE: &str = "libsqlite3.so.0";
const BUSY: NonZeroI32 = NonZeroI32::new(5).expect("not zero");

macro_rules! entries {
    ($($entry:ident = $name:literal;)*) => {$(
        struct $entry;
        impl Call for $entry {
            const ENTRY: &'static str = $name;
        }
        impl LibraryCall for $entry {
            type Handle = ();
            type Returned = c_int;
            type Fails = ByCode;
            const CODES: &'static [Code] = &[("SQLITE_BUSY", BUSY)];
            const MAY_WAIT: bool = false;
            const MOVES_OWNERSHIP: bool = false;
        }
    )*};
}

entries! {
    Open = "sqlite.open";
    CreateFunction = "sqlite.create_function";
    Exec = "sqlite.exec";
    Close = "sqlite.close";
}

worldports::library_calls! { "libsqlite3.so.0": [Open, CreateFunction, Exec, Close] }

type Db = *mut c_void;
type Row = unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_char, *mut *mut c_char) -> c_int;
type SqlFn = unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_void);

#[derive(Clone, Copy)]
struct Sqlite {
    open: unsafe extern "C" fn(*const c_char, *mut Db) -> c_int,
    create_function: unsafe extern "C" fn(Db, *const c_char, c_int, c_int, *mut c_void, Option<SqlFn>, *const c_void, *const c_void) -> c_int,
    exec: unsafe extern "C" fn(Db, *const c_char, Option<Row>, *mut c_void, *mut *mut c_char) -> c_int,
    close: unsafe extern "C" fn(Db) -> c_int,
    user_data: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    result: unsafe extern "C" fn(*mut c_void, c_int),
}

/// What the SQL function `tick()` works with.
struct Ticker {
    w: RealClockWorld,
    sqlite: Sqlite,
}

/// `tick()`: world calls, at which another thread may be picked, under SQLite's lock.
unsafe extern "C" fn tick(context: *mut c_void, _n: c_int, _values: *mut *mut c_void) {
    let user_data = TICKER_OF.lock().unwrap_or_else(PoisonError::into_inner).expect("set at the start").0;
    // SAFETY: the context is this call's.
    let data = unsafe { user_data(context) };
    // SAFETY: the function's user data is the `Ticker` it was made with, which outlives the
    // connection.
    let t = unsafe { &*data.cast::<Ticker>() };
    t.w.threads().yield_now();
    let _ = t.w.clock().now();
    t.w.threads().yield_now();
    // SAFETY: the context is this call's.
    unsafe { (t.sqlite.result)(context, 1) };
}

/// `sqlite3_user_data`, which `tick` needs before it knows its `Ticker`.
#[derive(Clone, Copy)]
struct UserData(unsafe extern "C" fn(*mut c_void) -> *mut c_void);
static TICKER_OF: Mutex<Option<UserData>> = Mutex::new(None);

/// A connection, which SQLite's own lock lets two threads share.
#[derive(Clone, Copy)]
struct Shared(Db);
// SAFETY: SQLite is built serialised (its default): a connection may be used by any thread.
unsafe impl Send for Shared {}

impl Sqlite {
    fn exec(self, w: &RealClockWorld, db: Shared, sql: &CStr, row: Option<Row>, arg: *mut c_void) {
        // SAFETY: the connection is open, and the text ends in a NUL.
        let code = w.call::<Exec>(()).run(|| unsafe { (self.exec)(db.0, sql.as_ptr(), row, arg, ptr::null_mut()) });
        assert_eq!(code, 0, "{sql:?}");
    }
}

/// Each run's order of rows.
static ORDERS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn two_desks(s: RealClockScenario) {
    let w = s.world();
    // SAFETY: each type is the function's in `sqlite3.h`.
    let sqlite = unsafe {
        Sqlite {
            open: symbol(&w, FILE, c"sqlite3_open"),
            create_function: symbol(&w, FILE, c"sqlite3_create_function"),
            exec: symbol(&w, FILE, c"sqlite3_exec"),
            close: symbol(&w, FILE, c"sqlite3_close"),
            user_data: symbol(&w, FILE, c"sqlite3_user_data"),
            result: symbol(&w, FILE, c"sqlite3_result_int"),
        }
    };
    *TICKER_OF.lock().unwrap_or_else(PoisonError::into_inner) = Some(UserData(sqlite.user_data));
    let ticker = Box::new(Ticker { w: w.clone(), sqlite });
    let mut db: Db = ptr::null_mut();
    // SAFETY: the path ends in a NUL, and `db` is written before the call returns.
    assert_eq!(w.call::<Open>(()).run(|| unsafe { (sqlite.open)(c":memory:".as_ptr(), &raw mut db) }), 0);
    let db = Shared(db);
    let data = ptr::from_ref(&*ticker).cast_mut().cast::<c_void>();
    // SAFETY: 1 is SQLITE_UTF8, and the ticker outlives the connection.
    let made = w
        .call::<CreateFunction>(())
        .run(|| unsafe { (sqlite.create_function)(db.0, c"tick".as_ptr(), 0, 1, data, Some(tick), ptr::null(), ptr::null()) });
    assert_eq!(made, 0);
    sqlite.exec(&w, db, c"CREATE TABLE fills(id INTEGER PRIMARY KEY, desk TEXT, n INT)", None, ptr::null_mut());

    let desks: Vec<_> = ["a", "b"]
        .into_iter()
        .map(|desk| {
            let mine = w.clone();
            let body = move || {
                let db = db;
                for n in 0..4 {
                    let sql = std::ffi::CString::new(format!("INSERT INTO fills(desk, n) VALUES('{desk}', {n} * tick())")).expect("no NUL");
                    sqlite.exec(&mine, db, &sql, None, ptr::null_mut());
                }
            };
            w.threads().spawn(desk, body).expect("a thread")
        })
        .collect();
    for mut desk in desks {
        assert!(w.threads().join_by(&mut desk, Timestamp::MAX).expect("joined").expect("ended").is_ok());
    }

    unsafe extern "C" fn row(out: *mut c_void, _n: c_int, values: *mut *mut c_char, _names: *mut *mut c_char) -> c_int {
        // SAFETY: `out` is the string below, and the row has two texts that are not null.
        unsafe {
            let out = &mut *out.cast::<String>();
            for i in 0..2 {
                out.push_str(&CStr::from_ptr(*values.add(i)).to_string_lossy());
            }
        }
        0
    }
    let mut order = String::new();
    sqlite.exec(&w, db, c"SELECT desk, n FROM fills ORDER BY id", Some(row), (&raw mut order).cast());
    for desk in ["a", "b"] {
        let its: String = order.as_bytes().chunks(2).filter(|row| row[0] == desk.as_bytes()[0]).map(|row| char::from(row[1])).collect();
        expect(&its.as_str()).eq("0123");
    }
    // SAFETY: the connection is open, and nothing uses it after.
    assert_eq!(w.call::<Close>(()).run(|| unsafe { (sqlite.close)(db.0) }), 0);
    ORDERS.lock().unwrap_or_else(PoisonError::into_inner).insert(order);
}

#[test]
fn no_row_is_lost_in_500_seeds_of_the_installed_sqlite() {
    if !Path::new("/usr/lib/x86_64-linux-gnu").join(FILE).exists() {
        return skip("the host has no libsqlite3.so.0");
    }
    let yaml = "world: { threads: { seeds: 500 }, libraries: { libsqlite3.so.0: { backend: real } } }";
    Scenario::from_yaml(yaml).on_clock::<RealClock>().each_seed(two_desks);
    let orders = ORDERS.lock().unwrap_or_else(PoisonError::into_inner).len();
    assert!(orders > 50, "the seeds made {orders} orders of eight rows");
}
