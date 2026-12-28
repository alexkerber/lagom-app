//! xattr 0.2.3 does not build on Linux with libc 0.2.190 or later (`ENOATTR` is gone), and zbus 6
//! needs a later libc. Its only user is `zed-async-tar`, which calls `set` when an archive is
//! unpacked with extended attributes. lagom unpacks no archives.
use std::{ffi::OsStr, io, path::Path};

pub fn set(_path: impl AsRef<Path>, _name: impl AsRef<OsStr>, _value: &[u8]) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
