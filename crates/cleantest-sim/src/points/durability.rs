//! The faults of a block device, declared at a durability point: `flush: EIO` fails the device's
//! cache flush under the call, with `device:` naming which device, `abort: true` aborting the
//! filesystem and `dir_sync: lies` choosing what a directory's sync answers afterwards.

use std::{format, string::String};

use super::decl::{FaultDecl, SYNC_ENTRIES};
use crate::{WorldError, error::refused};

/// What a failed cache flush does beyond failing the call it fires on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Flush {
    /// The block device whose flush fails; the one under the call's file when `None`.
    pub(crate) device: Option<String>,
    /// The filesystem aborts: every later call that changes it fails.
    pub(crate) abort: bool,
    /// After the abort, a directory's sync answers `Ok` and makes nothing durable.
    pub(crate) dir_sync_lies: bool,
}

/// The failed flush `d` declares for a call of `entry`, checked: `flush:` alone as the action,
/// at a durability point of the files, with `device:`, `abort:` and `dir_sync:` only beside it.
pub(super) fn flush_of(d: &FaultDecl, entry: &str, at: &str) -> Result<Option<Flush>, WorldError> {
    let Some(errno) = d.flush.as_deref() else {
        let beside = [("device", d.device.is_some()), ("abort", d.abort.is_some()), ("dir_sync", d.dir_sync.is_some())];
        return match beside.iter().find(|b| b.1) {
            Some((k, _)) => Err(refused(format!("{at}.{k}"), format!("`{k}:` says more of a failed flush: it stands beside `flush: EIO`"))),
            None => Ok(None),
        };
    };
    if d.fail.is_some() {
        return Err(refused(at, "a fault is one action: `fail:` fails the call alone, `flush:` fails it with the device's flush"));
    }
    if !SYNC_ENTRIES.contains(&entry) {
        return Err(refused(
            format!("{at}.flush"),
            format!("`flush:` applies to a durability point of the files, the call that sends the flush: {}", SYNC_ENTRIES.join(", ")),
        ));
    }
    if errno != "EIO" {
        return Err(refused(format!("{at}.flush"), format!("a failed cache flush answers `EIO`, not `{errno}`: write `flush: EIO`")));
    }
    let abort = match d.abort {
        None => false,
        Some(true) => true,
        Some(false) => {
            return Err(refused(
                format!("{at}.abort"),
                "`abort:` takes only `true`: a flush that fails without it aborts nothing; remove the key",
            ));
        }
    };
    let dir_sync_lies = match d.dir_sync.as_deref() {
        None => false,
        Some("lies") if abort => true,
        Some("lies") => {
            return Err(refused(
                format!("{at}.dir_sync"),
                "`dir_sync: lies` is what a directory's sync answers after an abort: it stands beside `abort: true`",
            ));
        }
        Some(v) => {
            return Err(refused(
                format!("{at}.dir_sync"),
                format!("`{v}` is not `lies`, the one value: without the key a directory's sync answers as its filesystem does"),
            ));
        }
    };
    Ok(Some(Flush {
        device: d.device.clone(),
        abort,
        dir_sync_lies,
    }))
}
