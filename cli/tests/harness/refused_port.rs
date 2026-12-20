//! A loopback port a dial is refused on, shared by the runtime's own tests
//! (`cli/runtime/lib.rs`) and the native suite (`cli/tests/native/shared.rs`).

/// A loopback port nothing listens on and nothing else can take, for a test
/// of a refused dial, held for as long as this value lives.
///
/// The port is the source port of a loopback connection this holds open, so
/// the kernel refuses a dial to it. The connection's socket binds it before
/// connecting, which keeps it from every other socket: neither a bind of port 0
/// nor the source port a dial picks can be it.
///
/// Each earlier way failed in CI:
/// - Binding port 0 and dropping the listener let the port go before the dial.
///   About one run in two hundred, another test's server was handed it.
/// - A free port below the ephemeral range was answered by a process listening
///   on its wildcard address.
/// - Linux hands a port that only a `connect` took to a dial to another
///   address. A dial picked the port it was dialling and connected to itself
///   (run 38121749107).
/// - A port bound and never listened on is refused on Linux, but macOS drops
///   the dial and it times out.
pub struct RefusedPort {
    pub port: u16,
    _held: (
        std::net::TcpListener,
        std::net::TcpStream,
        std::net::TcpStream,
    ),
}

impl RefusedPort {
    pub fn hold() -> RefusedPort {
        use std::os::fd::FromRawFd;
        // `struct sockaddr_in`. Apple's leads with its length.
        #[cfg(target_vendor = "apple")]
        type Family = u8;
        #[cfg(not(target_vendor = "apple"))]
        type Family = u16;
        #[repr(C)]
        struct SockaddrIn {
            #[cfg(target_vendor = "apple")]
            len: u8,
            family: Family,
            port: u16,
            addr: [u8; 4],
            zero: [u8; 8],
        }
        unsafe extern "C" {
            fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
            fn bind(fd: i32, addr: *const SockaddrIn, len: u32) -> i32;
            fn connect(fd: i32, addr: *const SockaddrIn, len: u32) -> i32;
            fn getsockname(fd: i32, addr: *mut SockaddrIn, len: *mut u32) -> i32;
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        const AF_INET: Family = 2;
        const SOCK_STREAM: i32 = 1;
        // Close-on-exec, as std opens every socket: a process another test
        // starts meanwhile must not hold the connection. Linux sets it in the
        // `socket` call; macOS has no such flag, so it's set straight after.
        const SOCK_CLOEXEC: i32 = if cfg!(target_vendor = "apple") {
            0
        } else {
            0o2_000_000
        };
        const F_SETFD: i32 = 2;
        const FD_CLOEXEC: i32 = 1;
        let size = std::mem::size_of::<SockaddrIn>() as u32;
        let loopback = |port: u16| SockaddrIn {
            #[cfg(target_vendor = "apple")]
            len: size as u8,
            family: AF_INET,
            port: port.to_be(),
            addr: [127, 0, 0, 1],
            zero: [0; 8],
        };
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a loopback listener");
        let to = loopback(listener.local_addr().expect("its address").port());
        let mut from = loopback(0);
        // SAFETY: a plain `socket` call; the descriptor is owned at once.
        let fd = unsafe { socket(AF_INET.into(), SOCK_STREAM | SOCK_CLOEXEC, 0) };
        assert!(fd >= 0, "a socket: {}", std::io::Error::last_os_error());
        // SAFETY: sets the flag of the descriptor just opened.
        assert_eq!(
            unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) },
            0,
            "close-on-exec"
        );
        // SAFETY: `fd` is a new descriptor nothing else owns.
        let client = unsafe { std::net::TcpStream::from_raw_fd(fd) };
        let mut len = size;
        // SAFETY: the addresses and `len` are locals of the size the calls are told.
        let connected = unsafe {
            bind(fd, &raw const from, size) == 0
                && connect(fd, &raw const to, size) == 0
                && getsockname(fd, &raw mut from, &raw mut len) == 0
        };
        assert!(
            connected,
            "a loopback connection from a bound port: {}",
            std::io::Error::last_os_error()
        );
        let (server, _) = listener.accept().expect("the connection accepted");
        RefusedPort {
            port: u16::from_be(from.port),
            _held: (listener, client, server),
        }
    }
}

#[cfg(test)]
mod tests {
    /// None of the sockets holding a refused port is handed to the processes
    /// other tests start.
    #[test]
    fn its_sockets_are_close_on_exec() {
        use std::os::fd::AsRawFd as _;
        unsafe extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        const F_GETFD: i32 = 1;
        const FD_CLOEXEC: i32 = 1;
        let held = super::RefusedPort::hold();
        let (listener, client, server) = &held._held;
        for fd in [listener.as_raw_fd(), client.as_raw_fd(), server.as_raw_fd()] {
            // SAFETY: `fcntl` only reads the descriptor's flags.
            let flags = unsafe { fcntl(fd, F_GETFD) };
            assert_eq!(flags & FD_CLOEXEC, FD_CLOEXEC, "descriptor {fd}");
        }
    }
}
