//! Files on Windows.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BAD_PATHNAME, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
    ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, ERROR_UNABLE_TO_REMOVE_REPLACED, HANDLE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle, LOCKFILE_EXCLUSIVE_LOCK,
    LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    MoveFileExW, ReplaceFileW,
};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::IO::OVERLAPPED;

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

pub fn open(path: &Path) -> io::Result<File> {
    if path.is_dir() {
        return Err(io::Error::other("is not a regular file"));
    }
    File::open(path)
}

/// Whether the error can go away by itself, or already has: while another
/// program replaces the file, it cannot be opened, and for a moment it is not
/// there.
pub fn is_passing(error: &io::Error, path: &Path) -> bool {
    let code = error.raw_os_error().unwrap_or_default() as u32;
    match code {
        ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED => !path.is_dir(),
        // Another aed can end and the next one begin between two looks, so one
        // is not enough. The second error is that of a file that is deleted
        // while the system looks up its name.
        ERROR_FILE_NOT_FOUND | ERROR_BAD_PATHNAME => (0..5).any(|_| {
            let is_there = is_there_or_replaced(path);
            if !is_there {
                std::thread::sleep(Duration::from_millis(2));
            }
            is_there
        }),
        _ => false,
    }
}

/// Whether the directory has the file, or its backup or new content, under the
/// names of `beside`.
fn is_there_or_replaced(path: &Path) -> bool {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    // That of a bare name is empty, which names no directory.
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let name = name.to_string_lossy().to_lowercase();
    let middle = format!("-{name}.");
    fs::read_dir(parent).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            let other = entry.file_name().to_string_lossy().to_lowercase();
            other == name || (other.starts_with(super::PREFIX) && other.contains(&middle))
        })
    })
}

/// Returns `false` if another program has the lock.
pub fn lock(file: &File) -> io::Result<bool> {
    // SAFETY: all fields are numbers or pointers that may be null.
    let mut place: OVERLAPPED = unsafe { std::mem::zeroed() };
    // A lock on Windows keeps others from reading what it covers. So it covers
    // one byte that no file has.
    place.Anonymous.Anonymous.Offset = u32::MAX - 1;
    place.Anonymous.Anonymous.OffsetHigh = i32::MAX as u32;
    let flags = LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY;
    // SAFETY: the handle is open, and `place` lives until the call returns.
    let result = unsafe { LockFileEx(file.as_raw_handle() as HANDLE, flags, 0, 1, 0, &mut place) };
    match check(result) {
        Ok(()) => Ok(true),
        Err(error) => {
            let code = error.raw_os_error().unwrap_or_default() as u32;
            // Some network drives have no locks. The content is compared again
            // before anything is written.
            Ok(!matches!(code, ERROR_LOCK_VIOLATION | ERROR_IO_PENDING))
        }
    }
}

fn information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    // SAFETY: the structure holds only numbers, and the handle is open.
    unsafe {
        let mut found = std::mem::zeroed();
        check(GetFileInformationByHandle(
            file.as_raw_handle() as HANDLE,
            &mut found,
        ))?;
        Ok(found)
    }
}

pub fn is_same_file(file: &File, path: &Path) -> io::Result<bool> {
    let now = match File::open(path) {
        Ok(now) => now,
        // Another aed is just replacing it.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) if is_passing(&error, path) => return Ok(false),
        Err(error) => return Err(error),
    };
    let (open, now) = (information(file)?, information(&now)?);
    let id = |info: &BY_HANDLE_FILE_INFORMATION| {
        (
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        )
    };
    Ok(id(&open) == id(&now))
}

pub fn is_read_only(file: &File, path: &Path) -> io::Result<bool> {
    if file.metadata()?.permissions().readonly() {
        return Ok(true);
    }
    let result = OpenOptions::new().write(true).open(path);
    Ok(result.is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied))
}

pub fn link_count(file: &File) -> u64 {
    information(file).map_or(1, |info| u64::from(info.nNumberOfLinks))
}

pub fn create(path: &Path, _is_replacing: bool) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// `ReplaceFile` asks for the right itself.
pub fn check_replaceable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// `ReplaceFileW` keeps access lists and attributes by itself.
pub fn copy_metadata(_from: &Path, _to: &File) -> io::Result<()> {
    Ok(())
}

pub fn sync(file: &File) -> io::Result<()> {
    file.sync_data()
}

/// `ReplaceFileW` makes the backup in the same step.
pub fn back_up(_path: &Path, backup: &Path) -> io::Result<bool> {
    Ok(!backup.exists())
}

pub fn replace(path: &Path, new: &Path, backup: Option<&Path>) -> io::Result<()> {
    with_patience(|| replace_once(path, new, backup))
}

/// Takes a file away, to a name that is not in use.
pub fn move_away(path: &Path, to: &Path) -> io::Result<()> {
    with_patience(|| move_file(path, to, 0))
}

/// Programs that search for viruses open new files for a moment.
fn with_patience(step: impl Fn() -> io::Result<()>) -> io::Result<()> {
    const TRIES: u32 = 20;
    for _ in 1..TRIES {
        let result = step();
        let code = result.as_ref().err().and_then(io::Error::raw_os_error);
        let is_passing = matches!(
            code.unwrap_or_default() as u32,
            ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED | ERROR_UNABLE_TO_REMOVE_REPLACED
        );
        if !is_passing {
            return result;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    step()
}

fn replace_once(path: &Path, new: &Path, backup: Option<&Path>) -> io::Result<()> {
    let backup_name = backup.map(wide);
    let backup_name = backup_name
        .as_ref()
        .map_or(std::ptr::null(), |name| name.as_ptr());
    // SAFETY: the names end with NUL and live until the call returns.
    let result = check(unsafe {
        ReplaceFileW(
            wide(path).as_ptr(),
            wide(new).as_ptr(),
            backup_name,
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    });
    // It can fail after the old file got its new name.
    if result.is_err()
        && let Some(backup) = backup.filter(|backup| backup.exists() && !path.exists())
    {
        move_file(backup, path, 0)?;
    }
    result
}

fn move_file(from: &Path, to: &Path, flags: u32) -> io::Result<()> {
    // SAFETY: the names end with NUL and live until the call returns.
    check(unsafe {
        MoveFileExW(
            wide(from).as_ptr(),
            wide(to).as_ptr(),
            flags | MOVEFILE_WRITE_THROUGH,
        )
    })
}

/// Fails if there is something at `path`.
pub fn place_new(new: &Path, path: &Path) -> io::Result<()> {
    move_file(new, path, 0)
}

/// The backup is the old file itself, with its access list.
pub fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    if to.exists() {
        move_file(from, to, MOVEFILE_REPLACE_EXISTING)
    } else {
        fs::rename(from, to)
    }
}

/// Puts off Ctrl+C.
pub struct Signals;

impl Signals {
    pub fn hold() -> Self {
        // SAFETY: without a handler, the call only sets a flag.
        unsafe { SetConsoleCtrlHandler(None, 1) };
        Self
    }

    pub fn is_pending(&self) -> bool {
        false
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { SetConsoleCtrlHandler(None, 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_that_pass() {
        // Tests run in the directory of the package.
        for code in [ERROR_FILE_NOT_FOUND, ERROR_BAD_PATHNAME] {
            let error = io::Error::from_raw_os_error(code as i32);
            let directory = std::env::current_dir().unwrap();
            assert!(is_passing(&error, Path::new("Cargo.toml")));
            assert!(is_passing(&error, &directory.join("Cargo.toml")));
            assert!(!is_passing(&error, Path::new("missing.toml")));
        }
    }
}
