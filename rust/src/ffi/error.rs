// Copyright 2025 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Error storage for FFI: global error for `stoolap_open` failures.

use std::cell::RefCell;
use std::ffi::CString;
use std::os::raw::c_char;

// Thread-local error for stoolap_open() failures (before a handle exists)
// and for stoolap_tx_commit/stoolap_tx_rollback failures (handle consumed).
// Thread-local storage ensures the returned pointer remains valid until the
// next API call on the same thread, without cross-thread races.
thread_local! {
    static THREAD_ERROR: RefCell<Option<CString>> = const { RefCell::new(None) };
}

pub(crate) fn set_global_error(msg: &str) {
    THREAD_ERROR.with(|cell| {
        *cell.borrow_mut() = CString::new(error_text(msg)).ok();
    });
}

pub(crate) fn global_error_ptr() -> *const c_char {
    THREAD_ERROR.with(|cell| {
        let borrow = cell.borrow();
        match &*borrow {
            Some(cs) => cs.as_ptr(),
            None => empty_cstr(),
        }
    })
}

/// Returns a pointer to a static empty C string.
pub(crate) fn empty_cstr() -> *const c_char {
    // SAFETY: b"\0" is a valid null-terminated C string.
    static EMPTY: &[u8] = b"\0";
    EMPTY.as_ptr() as *const c_char
}

// =========================================================================
// Error classes
// =========================================================================

/// A wording no class covers: the plugin counts these (stoolap drift)
pub const STOOLAP_ERR_UNKNOWN: i32 = 0;
/// A known error with no MariaDB counterpart: reported with its text
pub const STOOLAP_ERR_GENERIC: i32 = 1;
pub const STOOLAP_ERR_DUP_KEY: i32 = 2;
pub const STOOLAP_ERR_NO_REFERENCED_ROW: i32 = 3;
pub const STOOLAP_ERR_ROW_IS_REFERENCED: i32 = 4;
/// Retry the statement: a write conflict, a lock, a schema change
pub const STOOLAP_ERR_DEADLOCK: i32 = 5;
pub const STOOLAP_ERR_TABLE_EXISTS: i32 = 6;
pub const STOOLAP_ERR_NO_SUCH_TABLE: i32 = 7;
pub const STOOLAP_ERR_UNSUPPORTED: i32 = 8;
/// An integer expression past BIGINT's range
pub const STOOLAP_ERR_OUT_OF_RANGE: i32 = 9;
/// A write to a table the engine's open left read-only
pub const STOOLAP_ERR_TABLE_READONLY: i32 = 10;

/// The key a duplicate names: none, the PRIMARY KEY, or the n-th
/// table-level unique constraint of the CREATE TABLE
pub const STOOLAP_KEY_NONE: i32 = -1;
pub const STOOLAP_KEY_PRIMARY: i32 = -2;

use stoolap::core::Error;

thread_local! {
    /// The last error recorded with its value, by its message: its class
    /// comes from the value, not the wording
    static LAST: RefCell<Option<(String, (i32, i32))>> = const { RefCell::new(None) };
}

/// Whether a foreign key violation's `detail` is the parent side's: a
/// referenced row's delete or update, or a referenced table's drop. By how
/// the detail starts: the values it names later are the user's text
fn parent_side(detail: &str) -> bool {
    [
        "cannot delete row with ",
        "cannot update row with ",
        "cannot cascade-delete row with ",
        "cannot cascade-update row with ",
        "cannot drop/truncate table ",
        "cannot drop table ",
    ]
    .iter()
    .any(|p| detail.starts_with(p))
}

/// An error's message as a handle records it: C text, a NUL as `\0`.
/// `note_error` keys the class by the same text the plugin reads back.
pub(crate) fn error_text(msg: &str) -> String {
    msg.replace('\0', "\\0")
}

/// Notes `e`, which a handle has just recorded as its message
pub(crate) fn note_error(e: &Error) {
    let class = match e {
        Error::PrimaryKeyConstraint { .. } => (STOOLAP_ERR_DUP_KEY, STOOLAP_KEY_PRIMARY),
        Error::UniqueConstraint { index, .. } => (STOOLAP_ERR_DUP_KEY, unique_ordinal(index)),
        Error::ForeignKeyViolation { detail, .. } => {
            if parent_side(detail) {
                (STOOLAP_ERR_ROW_IS_REFERENCED, STOOLAP_KEY_NONE)
            } else {
                (STOOLAP_ERR_NO_REFERENCED_ROW, STOOLAP_KEY_NONE)
            }
        }
        Error::TableNotFound(_) | Error::ViewNotFound(_) | Error::TableOrViewNotFound(_) => {
            (STOOLAP_ERR_NO_SUCH_TABLE, STOOLAP_KEY_NONE)
        }
        Error::TableAlreadyExists(_)
        | Error::IndexAlreadyExists(_)
        | Error::ViewAlreadyExists(_) => (STOOLAP_ERR_TABLE_EXISTS, STOOLAP_KEY_NONE),
        Error::TableReadOnly { .. } => (STOOLAP_ERR_TABLE_READONLY, STOOLAP_KEY_NONE),
        // A write conflict, an aborted transaction, a schema change or a
        // view a truncate overtook: the engine says retry
        e if e.is_retryable() => (STOOLAP_ERR_DEADLOCK, STOOLAP_KEY_NONE),
        // The rest by their wording, as the plugin always read them
        _ => {
            LAST.with(|c| *c.borrow_mut() = None);
            return;
        }
    };
    LAST.with(|c| *c.borrow_mut() = Some((error_text(&e.to_string()), class)));
}

/// The n of stoolap's "unique_<table>_<n>" index
fn unique_ordinal(index: &str) -> i32 {
    index
        .rsplit_once('_')
        .filter(|_| index.starts_with("unique_"))
        .and_then(|(_, n)| n.parse::<u16>().ok())
        .map_or(STOOLAP_KEY_NONE, i32::from)
}

/// The class of a stoolap error message, most specific first. PK / UNIQUE /
/// FK anchor at the start, since the FK message contains "does not exist"
fn class_of_text(m: &str) -> (i32, i32) {
    let has = |n: &str| m.contains(n);
    let starts = |n: &str| m.starts_with(n);
    let class = if starts("primary key constraint failed") {
        return (STOOLAP_ERR_DUP_KEY, STOOLAP_KEY_PRIMARY);
    } else if let Some(rest) = m.strip_prefix("unique constraint failed for index ") {
        let index = rest.split(" on column ").next().unwrap_or("");
        return (STOOLAP_ERR_DUP_KEY, unique_ordinal(index));
    } else if starts("unique constraint failed") {
        STOOLAP_ERR_DUP_KEY
    } else if let Some(rest) = m.strip_prefix("foreign key constraint violation: ") {
        // The detail follows the parent's "'table(column)' \u{2014} "
        let detail = rest.split_once(")' \u{2014} ").map_or("", |(_, d)| d);
        if parent_side(detail) {
            STOOLAP_ERR_ROW_IS_REFERENCED
        } else {
            STOOLAP_ERR_NO_REFERENCED_ROW
        }
    } else if starts("not null constraint failed") || starts("CHECK constraint failed") {
        STOOLAP_ERR_GENERIC
    } else if has("; retry the statement") {
        // A schema change, or a truncate or drop overtaking the view
        STOOLAP_ERR_DEADLOCK
    } else if has("' already exists") {
        STOOLAP_ERR_TABLE_EXISTS
    } else if starts("column '") || starts("index '") {
        // Their lookups end in "' not found" too
        STOOLAP_ERR_GENERIC
    } else if has("' not found") {
        STOOLAP_ERR_NO_SUCH_TABLE
    } else if has("uncommitted changes")
        || has("write conflict")
        || starts("failed to acquire lock")
        || starts("transaction aborted")
        || starts("database is locked")
    {
        STOOLAP_ERR_DEADLOCK
    } else if has("not supported") || has("unsupported") {
        STOOLAP_ERR_UNSUPPORTED
    } else if starts("type error: Integer overflow in arithmetic operation: ")
        || starts("type error: Integer overflow in ABS: ")
        || starts("type error: Float overflow in arithmetic operation: ")
    {
        // As MariaDB's BIGINT and DOUBLE arithmetic fail (a SUM is a
        // DECIMAL there)
        STOOLAP_ERR_OUT_OF_RANGE
    } else if [
        "parse error",
        "division by zero",
        "type conversion error",
        "type error",
        "invalid argument",
        "value for column ",
        // A key's SET NULL on a NOT NULL column
        "foreign key column '",
        "IO error",
        "query cancelled",
        "transaction already",
        "transaction not started",
    ]
    .iter()
    .any(|p| starts(p))
    {
        STOOLAP_ERR_GENERIC
    } else {
        STOOLAP_ERR_UNKNOWN
    };
    (class, STOOLAP_KEY_NONE)
}

/// The class of the error `msg` (`STOOLAP_ERR_*`) and, for a duplicate,
/// the key it names in `key` (`STOOLAP_KEY_*` or an ordinal)
///
/// # Safety
///
/// `msg` must be a NUL-terminated string or NULL; `key` may be NULL.
#[no_mangle]
pub unsafe extern "C" fn stoolap_error_class(msg: *const c_char, key: *mut i32) -> i32 {
    let text = if msg.is_null() {
        ""
    } else {
        std::ffi::CStr::from_ptr(msg).to_str().unwrap_or("")
    };
    let (class, k) = LAST
        .with(|c| {
            c.borrow()
                .as_ref()
                .filter(|(m, _)| m.as_str() == text)
                .map(|(_, class)| *class)
        })
        .unwrap_or_else(|| class_of_text(text));
    if !key.is_null() {
        *key = k;
    }
    class
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The class `e` gets from its value, read back by its message as the
    /// plugin reads it
    fn value_class(e: &Error) -> i32 {
        note_error(e);
        let text = std::ffi::CString::new(error_text(&e.to_string())).unwrap();
        unsafe { stoolap_error_class(text.as_ptr(), std::ptr::null_mut()) }
    }

    #[test]
    fn value_classes() {
        let read_only = Error::TableReadOnly {
            table: "t".into(),
            reason: "its volumes could not be written".into(),
        };
        assert_eq!(value_class(&read_only), STOOLAP_ERR_TABLE_READONLY);
        // Retry the statement: what the engine calls retryable
        let conflict = Error::write_conflict("t", Some(3), Some(7), "row 3 of table 't'");
        assert_eq!(value_class(&conflict), STOOLAP_ERR_DEADLOCK);
        assert_eq!(
            value_class(&Error::TransactionAborted),
            STOOLAP_ERR_DEADLOCK
        );
        assert_eq!(value_class(&Error::ViewOvertaken), STOOLAP_ERR_DEADLOCK);
    }

    #[test]
    fn text_classes() {
        let c = |m: &str| class_of_text(m);
        assert_eq!(
            c("primary key constraint failed with 3 already exists in this table"),
            (STOOLAP_ERR_DUP_KEY, STOOLAP_KEY_PRIMARY)
        );
        assert_eq!(c("unique constraint failed for index unique_t_on_x_2 on column a, b with value (1, 2)"), (STOOLAP_ERR_DUP_KEY, 2));
        assert_eq!(c("foreign key constraint violation: column 'p' in table 'c' references 'p(id)' — cannot delete row with id = 1 — still referenced by table 'c'"), (STOOLAP_ERR_ROW_IS_REFERENCED, STOOLAP_KEY_NONE));
        assert_eq!(c("foreign key constraint violation: column 'p' in table 'c' references 'p(id)' — cannot drop/truncate table 'p' — rows in 'c' still reference it").0, STOOLAP_ERR_ROW_IS_REFERENCED);
        // A missing parent value reading like the parent side's wording
        assert_eq!(c("foreign key constraint violation: column 'p' in table 'c' references 'p(code)' — referenced row with code = still reference it does not exist").0, STOOLAP_ERR_NO_REFERENCED_ROW);
        assert_eq!(c("foreign key constraint violation: column 'p' in table 'c' references 'p(code)' — referenced row with code = x — still referenced by table 'c' does not exist").0, STOOLAP_ERR_NO_REFERENCED_ROW);
        assert_eq!(c("foreign key constraint violation: column 'p' in table 'c' references 'p(id)' — referenced row does not exist").0, STOOLAP_ERR_NO_REFERENCED_ROW);
        assert_eq!(
            c("write conflict: row 3 was modified by another transaction").0,
            STOOLAP_ERR_DEADLOCK
        );
        assert_eq!(c("column 'x' not found").0, STOOLAP_ERR_GENERIC);
        assert_eq!(
            c("foreign key column 'pid' has ON UPDATE SET NULL but is NOT NULL").0,
            STOOLAP_ERR_GENERIC
        );
        assert_eq!(c("table 'x' not found").0, STOOLAP_ERR_NO_SUCH_TABLE);
        assert_eq!(
            c("invalid argument: row-pump UPDATE/DELETE ... is unsupported.").0,
            STOOLAP_ERR_UNSUPPORTED
        );
        assert_eq!(
            c("type error: Integer overflow in arithmetic operation: 9223372036854775807 and 1").0,
            STOOLAP_ERR_OUT_OF_RANGE
        );
        assert_eq!(
            c("type error: Integer overflow in ABS: -9223372036854775808").0,
            STOOLAP_ERR_OUT_OF_RANGE
        );
        assert_eq!(
            c("type error: Float overflow in arithmetic operation: 1e308 and 10").0,
            STOOLAP_ERR_OUT_OF_RANGE
        );
        assert_eq!(
            c("type error: Integer overflow in SUM: 1 is outside the INTEGER range").0,
            STOOLAP_ERR_GENERIC
        );
        assert_eq!(c("something new").0, STOOLAP_ERR_UNKNOWN);
        assert_eq!(unique_ordinal("unique_a_1b_12"), 12);
        assert_eq!(unique_ordinal("idx_x"), STOOLAP_KEY_NONE);
    }
}
