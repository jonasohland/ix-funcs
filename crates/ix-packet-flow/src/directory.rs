//! The directories of flows in a domain.
//!
//! The writer has an exclusive lock on the data file. A flow without a lock is unused, because its writer has
//! crashed. Only a process with the lock renames or deletes the directory of a flow.

use std::{
    ffi::{CString, OsString},
    fs::{self, File, OpenOptions, Permissions, TryLockError},
    io,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{Error, Result, io_error, mapping::Mapping};

const SUFFIX: &str = ".ix-packet-flow";
const TEMPORARY_PREFIX: &str = ".ix-packet-tmp-";
const DEFINITION_FILE: &str = "flow_def.json";
const DATA_FILE: &str = "data";

/// A new temporary directory has no lock for a short time.
const MIN_TEMPORARY_AGE: Duration = Duration::from_secs(60);

pub(crate) fn flow_path(domain: &Path, id: &str) -> Result<PathBuf> {
    let is_uuid = id.len() == 36
        && id.bytes().enumerate().all(|(position, byte)| match position {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        });
    if !is_uuid {
        return Err(Error::InvalidId(id.into()));
    }
    Ok(domain.join(format!("{}{SUFFIX}", id.to_ascii_lowercase())))
}

pub(crate) fn data_path(directory: &Path) -> PathBuf {
    directory.join(DATA_FILE)
}

pub(crate) fn definition_path(directory: &Path) -> PathBuf {
    directory.join(DEFINITION_FILE)
}

fn c_path(path: &Path) -> io::Result<CString> {
    Ok(CString::new(path.as_os_str().as_bytes())?)
}

/// A directory that is not visible as a flow. Dropping it deletes it.
pub(crate) struct Temporary(PathBuf);

impl Temporary {
    pub fn create(domain: &Path) -> Result<Self> {
        let create = || {
            let template = c_path(&domain.join(format!("{TEMPORARY_PREFIX}XXXXXX")))?.into_raw();
            let created = unsafe { !libc::mkdtemp(template).is_null() };
            let error = io::Error::last_os_error();
            let path = unsafe { CString::from_raw(template) };
            if created { Ok(PathBuf::from(OsString::from_vec(path.into_bytes()))) } else { Err(error) }
        };
        create().map(Self).map_err(io_error(domain))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Gives the directory the name of a flow. Returns whether the name was free.
    pub fn publish(&self, flow: &Path) -> Result<bool> {
        let publish = || {
            fs::set_permissions(&self.0, Permissions::from_mode(0o755))?;
            let (from, to) = (c_path(&self.0)?, c_path(flow)?);
            let status = unsafe {
                libc::renameat2(libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE)
            };
            if status == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
        };
        match publish() {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(io_error(flow)(error)),
        }
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        // Does nothing after `publish`, because the path does not exist anymore.
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn create_data(directory: &Path) -> io::Result<File> {
    let file = OpenOptions::new().read(true).write(true).create_new(true).mode(0o664).open(data_path(directory))?;
    file.try_lock()?;
    Ok(file)
}

/// Whether the directory still has this data file. It can have been replaced after the file was opened.
pub(crate) fn has_data(directory: &Path, file: &File) -> io::Result<bool> {
    let opened = file.metadata()?;
    match fs::metadata(data_path(directory)) {
        Ok(current) => Ok((current.dev(), current.ino()) == (opened.dev(), opened.ino())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Removes a flow whose data file is locked by the caller. The name is free after this, also if an error occurs
/// while the files are deleted.
pub(crate) fn remove_locked(domain: &Path, directory: &Path, data: &File) -> Result<()> {
    if !has_data(directory, data).map_err(io_error(directory))? {
        return Ok(());
    }
    let temporary = Temporary::create(domain)?;
    // Replaces the empty directory.
    fs::rename(directory, temporary.path()).map_err(io_error(directory))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Removal {
    Removed,
    /// Another process has the lock.
    InUse,
    /// The directory was removed or replaced by another process.
    Changed,
}

/// Removes the flow if it has no writer, and wakes its readers.
pub(crate) fn remove_if_unused(domain: &Path, directory: &Path) -> Result<Removal> {
    let error = io_error(directory);
    let data = match OpenOptions::new().read(true).write(true).open(data_path(directory)) {
        Ok(data) => data,
        Err(open_error) if open_error.kind() == io::ErrorKind::NotFound => return Ok(Removal::Changed),
        Err(open_error) => return Err(error(open_error)),
    };
    match data.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(Removal::InUse),
        Err(TryLockError::Error(lock_error)) => return Err(error(lock_error)),
    }
    if !has_data(directory, &data).map_err(&error)? {
        return Ok(Removal::Changed);
    }
    if let Some(mapping) = Mapping::open(&data, true).map_err(&error)? {
        mapping.close();
    }
    remove_locked(domain, directory, &data)?;
    Ok(Removal::Removed)
}

fn remove_old_temporary(directory: &Path) -> io::Result<()> {
    let age = fs::metadata(directory)?.modified()?.elapsed().unwrap_or_default();
    if age < MIN_TEMPORARY_AGE {
        return Ok(());
    }
    // Keeps the lock until the directory is deleted.
    let _data = match File::open(data_path(directory)) {
        Ok(data) => {
            data.try_lock()?;
            Some(data)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    fs::remove_dir_all(directory)
}

/// Removes the flows in the domain whose writers have crashed, and returns their number. Also deletes temporary
/// directories of crashed processes. Skips a flow if it cannot be removed, for example without permission.
pub fn remove_unused(domain: impl AsRef<Path>) -> Result<usize> {
    let domain = domain.as_ref();
    let mut count = 0;
    for entry in fs::read_dir(domain).map_err(io_error(domain))? {
        let path = entry.map_err(io_error(domain))?.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        if name.starts_with(TEMPORARY_PREFIX) {
            let _ = remove_old_temporary(&path);
        } else if name.ends_with(SUFFIX) && matches!(remove_if_unused(domain, &path), Ok(Removal::Removed)) {
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_the_flow_id() {
        let path = |id| flow_path(Path::new("/domain"), id);
        let expected = "/domain/5fbec3b1-1b0f-417d-9059-8b94a47197ed.ix-packet-flow";
        assert_eq!(path("5FBEC3B1-1b0f-417d-9059-8b94a47197ed").unwrap(), Path::new(expected));
        assert!(matches!(path("../c3b1-1b0f-417d-9059-8b94a47197ed"), Err(Error::InvalidId(_))));
        assert!(matches!(path(""), Err(Error::InvalidId(_))));
    }
}
