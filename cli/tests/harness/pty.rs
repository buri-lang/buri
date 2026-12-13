//! Pseudo-terminals for tests that run `buri` with a terminal in front of it.
//!
//! Both sides open close-on-exec, in the `open` call itself. Tests in one
//! binary run on many threads, and a side opened without the flag, as
//! `posix_openpt` and `openpty` open them, is inherited by every process any
//! other test starts until this test closes it. Under a low open-file limit
//! that one extra descriptor is enough to make a build fail with "Too many
//! open files".

use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::OpenOptionsExt as _;

const O_NOCTTY: i32 = if cfg!(target_os = "linux") {
    0o400
} else {
    0x20000
};

unsafe extern "C" {
    fn grantpt(fd: i32) -> i32;
    fn unlockpt(fd: i32) -> i32;
    fn ptsname(fd: i32) -> *const std::ffi::c_char;
}

/// A new pseudo-terminal: the side a terminal emulator holds, and the path of
/// the side a program runs on, which [`side`] opens.
pub fn open() -> (File, String) {
    let main = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(O_NOCTTY)
        .open("/dev/ptmx")
        .expect("a pseudo-terminal opens");
    let fd = main.as_raw_fd();
    // SAFETY: plain calls on a descriptor this function owns; `ptsname`'s
    // string is copied before anything else can call it.
    let name = unsafe {
        assert_eq!(grantpt(fd), 0, "grantpt failed");
        assert_eq!(unlockpt(fd), 0, "unlockpt failed");
        std::ffi::CStr::from_ptr(ptsname(fd))
            .to_string_lossy()
            .into_owned()
    };
    (main, name)
}

/// The side of the pseudo-terminal at `name` that a program runs on.
pub fn side(name: &str) -> File {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(O_NOCTTY)
        .open(name)
        .expect("the terminal's other side opens")
}

#[cfg(test)]
mod pty_tests {
    use super::*;

    /// Neither side of a pseudo-terminal is handed to the processes other
    /// tests start.
    #[test]
    fn both_sides_close_on_exec() {
        unsafe extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        const F_GETFD: i32 = 1;
        const FD_CLOEXEC: i32 = 1;
        let (main, name) = open();
        let side = side(&name);
        for file in [&main, &side] {
            // SAFETY: `fcntl` only reads the descriptor's flags.
            let flags = unsafe { fcntl(file.as_raw_fd(), F_GETFD) };
            assert_eq!(flags & FD_CLOEXEC, FD_CLOEXEC);
        }
    }
}
