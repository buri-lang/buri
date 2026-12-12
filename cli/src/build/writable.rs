//! Waiting until a socket has room for what is written next.
//!
//! A plain write to a full socket waits for the reader. On macOS, a message
//! with descriptors beside it doesn't: sent while the reader has yet to read
//! nearly a socket's worth, it fails at once with `EMSGSIZE`, "Message too
//! long". `launcher` sends one with every start, and a launcher slow to start
//! reading, as under coverage, had half of sixteen suites fail to run.

use std::os::fd::RawFd;

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

const POLLOUT: i16 = 4;

unsafe extern "C" {
    /// The count is an `unsigned long`, Linux's `nfds_t`. macOS declares an
    /// `unsigned int` and reads the low half of the same register, which
    /// holds a count of one whole.
    fn poll(fds: *mut PollFd, count: std::ffi::c_ulong, timeout: i32) -> i32;
}

/// Returns once `socket` reads as writable: once its reader has read it down
/// to its low-water mark, kilobytes below full, where a message with
/// descriptors fits. With one writer at a time, the room is still there when
/// that writer sends.
pub fn wait(socket: RawFd) {
    let mut writable = PollFd {
        fd: socket,
        events: POLLOUT,
        revents: 0,
    };
    // SAFETY: one `pollfd`, alive across the call.
    unsafe { poll(&mut writable, 1, -1) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::os::fd::AsRawFd as _;
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// A full socket waits until its reader has read from it.
    #[test]
    fn a_full_socket_is_waited_for_until_its_reader_reads() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        let mut filled = 0;
        while let Ok(wrote) = (&ours).write(&[0; 512]) {
            filled += wrote;
        }
        let reading = Arc::new(AtomicBool::new(false));
        let reader = {
            let reading = Arc::clone(&reading);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(200));
                reading.store(true, Ordering::SeqCst);
                let mut all = vec![0; filled];
                theirs.read_exact(&mut all).unwrap();
            })
        };
        wait(ours.as_raw_fd());
        assert!(
            reading.load(Ordering::SeqCst),
            "the wait ended before the reader read"
        );
        reader.join().unwrap();
    }
}
