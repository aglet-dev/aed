//! Files on Linux and macOS.

use std::ffi::CString;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::Path;

fn check(result: libc::c_int) -> io::Result<()> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn open(path: &Path) -> io::Result<File> {
    // A pipe would block until someone writes to it.
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(libc::O_NONBLOCK);
    options.open(path)
}

/// Whether the error can go away by itself. A name always leads to a file here,
/// even while it is replaced.
pub fn is_passing(_error: &io::Error, _path: &Path) -> bool {
    false
}

/// Returns `false` if another program has the lock.
pub fn lock(file: &File) -> io::Result<bool> {
    // SAFETY: the descriptor is open.
    match check(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }) {
        Ok(()) => Ok(true),
        Err(error) => match error.raw_os_error() {
            Some(libc::EWOULDBLOCK) => Ok(false),
            Some(libc::EINTR) => Ok(false),
            // Some network drives have no locks. The content is compared again
            // before anything is written.
            _ => Ok(true),
        },
    }
}

pub fn is_same_file(file: &File, path: &Path) -> io::Result<bool> {
    let (open, now) = (file.metadata()?, fs::metadata(path)?);
    Ok((open.dev(), open.ino()) == (now.dev(), now.ino()))
}

pub fn is_read_only(file: &File, path: &Path) -> io::Result<bool> {
    // Root may write to any file, but the owner meant it to stay.
    if file.metadata()?.mode() & 0o222 == 0 {
        return Ok(true);
    }
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: the path is a string that ends with NUL.
    Ok(unsafe { libc::access(path.as_ptr(), libc::W_OK) } != 0)
}

pub fn link_count(file: &File) -> u64 {
    file.metadata().map_or(1, |metadata| metadata.nlink())
}

/// A new file. One that will replace another is private until it gets the
/// permissions of that one.
pub fn create(path: &Path, is_replacing: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    options.mode(if is_replacing { 0o600 } else { 0o666 });
    options.open(path)
}

/// Fails if an access list forbids to delete the file. Then it could not be
/// replaced, and copies with the same list could not be removed.
#[cfg(target_vendor = "apple")]
pub fn check_replaceable(path: &Path) -> io::Result<()> {
    /// From `sys/unistd.h`.
    const DELETE_OK: libc::c_int = 1 << 12;
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: the path is a string that ends with NUL.
    match check(unsafe { libc::access(path.as_ptr(), DELETE_OK) }) {
        Err(error) if matches!(error.raw_os_error(), Some(libc::EACCES | libc::EPERM)) => {
            Err(io::Error::other(
                "cannot be replaced: its access list, or that of its directory, forbids to delete it",
            ))
        }
        _ => Ok(()),
    }
}

#[cfg(not(target_vendor = "apple"))]
pub fn check_replaceable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Permissions, owner, access lists and extended attributes. Fails if one of
/// them cannot be kept.
pub fn copy_metadata(from: &Path, to: &File) -> io::Result<()> {
    let source = open(from)?;
    let (old, new) = (source.metadata()?, to.metadata()?);
    let owner = (old.uid() != new.uid()).then_some(old.uid());
    let group = (old.gid() != new.gid()).then_some(old.gid());
    if owner.is_some() || group.is_some() {
        let failed = |error| {
            io::Error::other(format!(
                "its owner {}:{} cannot be kept: {error}",
                old.uid(),
                old.gid()
            ))
        };
        fchown(to, owner, group).map_err(failed)?;
    }
    let failed = |error| {
        io::Error::other(format!(
            "its access list or attributes cannot be kept: {error}"
        ))
    };
    copy_attributes(&source, to).map_err(failed)?;
    // Last, since a change of the owner can take rights away.
    to.set_permissions(Permissions::from_mode(old.mode() & 0o7777))
}

#[cfg(target_vendor = "apple")]
fn copy_attributes(from: &File, to: &File) -> io::Result<()> {
    let what = libc::COPYFILE_ACL | libc::COPYFILE_XATTR;
    // SAFETY: both descriptors are open, and no state is passed.
    check(unsafe { libc::fcopyfile(from.as_raw_fd(), to.as_raw_fd(), std::ptr::null_mut(), what) })
}

/// Access lists are extended attributes on Linux.
#[cfg(not(target_vendor = "apple"))]
fn copy_attributes(from: &File, to: &File) -> io::Result<()> {
    let (from, to) = (from.as_raw_fd(), to.as_raw_fd());
    let is_unsupported =
        |error: &io::Error| matches!(error.raw_os_error(), Some(libc::ENOTSUP | libc::ENOSYS));
    // SAFETY: the buffer has the length that is passed, or is not used.
    let names = read_all(|buffer, length| unsafe { libc::flistxattr(from, buffer.cast(), length) });
    let names = match names {
        Ok(names) => names,
        Err(error) if is_unsupported(&error) => return Ok(()),
        Err(error) => return Err(error),
    };
    for name in names
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let c_name = CString::new(name)?;
        // SAFETY: as above, and the name ends with NUL.
        let value = read_all(|buffer, length| unsafe {
            libc::fgetxattr(from, c_name.as_ptr(), buffer.cast(), length)
        });
        let value = match value {
            Ok(value) => value,
            Err(error) if error.raw_os_error() == Some(libc::ENODATA) => continue,
            Err(error) => return Err(error),
        };
        // SAFETY: name and value are valid for the call.
        let result = check(unsafe {
            libc::fsetxattr(to, c_name.as_ptr(), value.as_ptr().cast(), value.len(), 0)
        });
        // The system sets its own labels, and drops capabilities of a file
        // whenever it is written.
        let is_of_system = name.starts_with(b"security.") || name.starts_with(b"trusted.");
        if !is_of_system {
            result?;
        }
    }
    Ok(())
}

/// Calls once for the length and once for the content.
#[cfg(not(target_vendor = "apple"))]
fn read_all(call: impl Fn(*mut u8, usize) -> isize) -> io::Result<Vec<u8>> {
    loop {
        let length = call(std::ptr::null_mut(), 0);
        if length < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0; length as usize];
        if buffer.is_empty() {
            return Ok(buffer);
        }
        let length = call(buffer.as_mut_ptr(), buffer.len());
        if length >= 0 {
            buffer.truncate(length as usize);
            return Ok(buffer);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ERANGE) {
            return Err(error);
        }
    }
}

/// Makes sure that the content is on the disk before the name points to it.
#[cfg(target_vendor = "apple")]
pub fn sync(file: &File) -> io::Result<()> {
    // `sync_all` empties the cache of the whole disk, which takes long. A
    // barrier keeps the order, which is enough.
    // SAFETY: the descriptor is open.
    let result = check(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) });
    result.or_else(|_| check(unsafe { libc::fsync(file.as_raw_fd()) }))
}

#[cfg(not(target_vendor = "apple"))]
pub fn sync(file: &File) -> io::Result<()> {
    file.sync_data()
}

/// Gives the file a second name. Where that is not possible, copies it.
/// Returns whether there is a backup now.
pub fn back_up(path: &Path, backup: &Path) -> io::Result<bool> {
    if fs::hard_link(path, backup).is_ok() {
        return Ok(true);
    }
    let bytes = fs::read(path)?;
    let mut file = create(backup, true)?;
    let result = io::Write::write_all(&mut file, &bytes)
        .and_then(|()| copy_metadata(path, &file))
        .and_then(|()| sync(&file));
    if let Err(error) = result {
        let _ = fs::remove_file(backup);
        return Err(error);
    }
    Ok(true)
}

pub fn replace(path: &Path, new: &Path, _backup: Option<&Path>) -> io::Result<()> {
    fs::rename(new, path)
}

/// Takes a file away, to a name that is not in use.
pub fn move_away(path: &Path, to: &Path) -> io::Result<()> {
    fs::rename(path, to)
}

/// Fails if there is something at `path`.
pub fn place_new(new: &Path, path: &Path) -> io::Result<()> {
    match fs::hard_link(new, path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        // No second names on this file system.
        Err(_) if fs::symlink_metadata(path).is_err() => fs::rename(new, path),
        Err(error) => Err(error),
    }
}

pub fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Puts off the signals that would end the program between two files.
pub struct Signals {
    before: libc::sigset_t,
}

const HELD: [libc::c_int; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];

impl Signals {
    pub fn hold() -> Self {
        let mut set = MaybeUninit::uninit();
        let mut before = MaybeUninit::uninit();
        // SAFETY: the calls fill both sets before they are used.
        unsafe {
            libc::sigemptyset(set.as_mut_ptr());
            for signal in HELD {
                libc::sigaddset(set.as_mut_ptr(), signal);
            }
            libc::pthread_sigmask(libc::SIG_BLOCK, set.as_ptr(), before.as_mut_ptr());
            Self {
                before: before.assume_init(),
            }
        }
    }

    /// Whether one of them has arrived.
    pub fn is_pending(&self) -> bool {
        let mut set = MaybeUninit::uninit();
        // SAFETY: `sigpending` fills the set if it succeeds.
        unsafe {
            libc::sigpending(set.as_mut_ptr()) == 0
                && HELD.iter().any(|signal| {
                    libc::sigismember(set.as_ptr(), *signal) == 1
                        && libc::sigismember(&self.before, *signal) == 0
                })
        }
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        // SAFETY: the set was filled by `hold`.
        unsafe {
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.before, std::ptr::null_mut());
        }
    }
}
