//! Kernel-owned registration exclusivity across independent service instances.
//! The inode is immutable to workers; byte ranges are not persisted data.
use nix::{
    fcntl::{FcntlArg, fcntl},
    libc,
    unistd::Group,
};
use rustix::{
    fd::OwnedFd,
    fs::{FileType, Mode, OFlags, Stat, fstat, open, openat},
};
use std::{io, os::fd::AsRawFd};
use uuid::Uuid;

const ROOT: &str = "/run/rpt-advanced-phone";
const FILE: &str = "owners.lock";
const GROUP: &str = "rptadv-phone-owners";

pub(super) struct AccountClaim {
    _lock: OwnedFd,
    native_may_be_live: bool,
}

fn open_parent(path: &str) -> io::Result<OwnedFd> {
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    check_parent(&fstat(&fd)?)?;
    Ok(fd)
}

fn check_parent(info: &Stat) -> io::Result<()> {
    if info.st_uid != 0 || info.st_mode & 0o022 != 0 {
        Err(io::ErrorKind::PermissionDenied.into())
    } else {
        Ok(())
    }
}

fn open_inode(directory: &OwnedFd) -> io::Result<OwnedFd> {
    Ok(openat(
        directory,
        FILE,
        OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?)
}

fn check_inode(info: &Stat, gid: u32) -> io::Result<()> {
    if info.st_uid != 0
        || info.st_gid != gid
        || FileType::from_raw_mode(info.st_mode) != FileType::RegularFile
        || info.st_mode & 0o7777 != 0o660
        || info.st_nlink != 1
    {
        Err(io::ErrorKind::PermissionDenied.into())
    } else {
        Ok(())
    }
}

fn lock_range(file: &OwnedFd, canonical_account: Uuid) -> io::Result<()> {
    // Fixed FNV-1a across compiler and package versions. A collision is
    // conservative: it denies a second owner, never admits a duplicate.
    let slot = canonical_account
        .as_bytes()
        .iter()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
    let range = libc::flock {
        l_type: libc::F_WRLCK as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: (slot & ((1 << 62) - 1)) as libc::off_t,
        l_len: 1,
        l_pid: 0,
    };
    fcntl(file.as_raw_fd(), FcntlArg::F_OFD_SETLK(&range)).map_err(|cause| {
        if matches!(cause, nix::errno::Errno::EAGAIN | nix::errno::Errno::EACCES) {
            io::ErrorKind::WouldBlock.into()
        } else {
            io::Error::from_raw_os_error(cause as i32)
        }
    })?;
    Ok(())
}

impl AccountClaim {
    pub(super) fn acquire(canonical_account: Uuid) -> io::Result<Self> {
        let directory = open_parent(ROOT)?;
        let file = open_inode(&directory)?;
        let gid = Group::from_name(GROUP)
            .map_err(|cause| io::Error::from_raw_os_error(cause as i32))?
            .ok_or(io::ErrorKind::PermissionDenied)?
            .gid
            .as_raw();
        check_inode(&fstat(&file)?, gid)?;
        lock_range(&file, canonical_account)?;
        Ok(Self {
            _lock: file,
            native_may_be_live: false,
        })
    }

    pub(super) fn activating(&mut self) {
        self.native_may_be_live = true;
    }

    pub(super) fn retired(&mut self) {
        self.native_may_be_live = false;
    }
}

impl Drop for AccountClaim {
    fn drop(&mut self) {
        if self.native_may_be_live {
            // Do not release the lock before a still-live native owner. The
            // kernel closes this process's descriptors on process retirement.
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_or_untrusted_namespaces_do_not_yield_a_lock_inode() {
        assert!(open_parent("/proc/self/no-rptadv-owners").is_err());
        assert!(open_parent("/proc/self").is_err()); // no-follow
        let proc = open("/proc", OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
        assert!(open_inode(&proc).is_err());
        let mut info = fstat(&proc).unwrap();
        info.st_uid = 1;
        assert_eq!(
            check_parent(&info).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        info.st_uid = 0;
        info.st_mode |= 0o020;
        assert_eq!(
            check_parent(&info).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn only_the_preprovisioned_inode_shape_is_accepted() {
        let proc = open("/proc", OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
        let mut info = fstat(&proc).unwrap();
        info.st_uid = 0;
        info.st_gid = 999;
        info.st_mode = libc::S_IFREG | 0o660;
        info.st_nlink = 1;
        check_inode(&info, 999).unwrap();

        for invalid in 0..5 {
            let mut wrong = info;
            match invalid {
                0 => wrong.st_uid = 1000,
                1 => wrong.st_gid = 1000,
                2 => wrong.st_mode = libc::S_IFIFO | 0o660,
                3 => wrong.st_mode |= 0o002,
                _ => wrong.st_nlink = 2,
            }
            assert_eq!(
                check_inode(&wrong, 999).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }

    #[test]
    fn unsupported_lock_operations_are_not_reported_as_contention() {
        let readonly = open("/proc/self/status", OFlags::RDONLY, Mode::empty()).unwrap();
        let failure = lock_range(&readonly, Uuid::new_v4()).unwrap_err();
        assert_ne!(failure.kind(), io::ErrorKind::WouldBlock);
    }
}
