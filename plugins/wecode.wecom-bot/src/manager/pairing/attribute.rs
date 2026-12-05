//! Descriptor-bound, non-secret metadata; never retain a link to credentials.
use super::Generation;
use std::{fs::File, io};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod native {
    use super::*;
    use std::os::fd::AsRawFd;

    const NAME: &std::ffi::CStr = c"user.wecode.pairing-v1";

    pub(super) fn read(file: &File) -> io::Result<Option<Generation>> {
        let mut value = [0; 16];
        let fd = file.as_raw_fd();
        let (name, dst) = (NAME.as_ptr(), value.as_mut_ptr().cast());
        // SAFETY: fd is live, name is NUL-terminated and dst has value.len() writable bytes.
        #[cfg(target_os = "macos")]
        let n = unsafe { libc::fgetxattr(fd, name, dst, value.len(), 0, 0) };
        #[cfg(target_os = "linux")]
        let n = unsafe { libc::fgetxattr(fd, name, dst, value.len()) };
        if n < 0 {
            let error = io::Error::last_os_error();
            #[cfg(target_os = "macos")]
            let missing = libc::ENOATTR;
            #[cfg(target_os = "linux")]
            let missing = libc::ENODATA;
            return if error.raw_os_error() == Some(missing)
                || error.kind() == io::ErrorKind::Unsupported
            {
                Ok(None)
            } else {
                Err(error)
            };
        }
        if n as usize != value.len() {
            return Err(io::Error::other("invalid pairing metadata"));
        }
        Ok(Some(value))
    }

    pub(super) fn write(file: &File, value: &Generation) -> io::Result<()> {
        let fd = file.as_raw_fd();
        let (name, src) = (NAME.as_ptr(), value.as_ptr().cast());
        // SAFETY: fd is live, name is NUL-terminated and src has value.len() readable bytes.
        #[cfg(target_os = "macos")]
        let rc = unsafe { libc::fsetxattr(fd, name, src, value.len(), 0, libc::XATTR_CREATE) };
        #[cfg(target_os = "linux")]
        let rc = unsafe { libc::fsetxattr(fd, name, src, value.len(), libc::XATTR_CREATE) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn read(file: &File) -> io::Result<Option<Generation>> {
    native::read(file)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn read(_: &File) -> io::Result<Option<Generation>> {
    Ok(None)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn write(file: &File, value: &Generation) -> io::Result<()> {
    native::write(file, value)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn write(_: &File, _: &Generation) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}
