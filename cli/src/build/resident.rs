//! Links through a linker started once rather than once a link.
//!
//! `ld64.lld` spends about 146M instructions starting: loading `libLLVM.dylib`
//! and running its static initializers. That was a quarter of the linking in a
//! build of a dozen programs, and almost half in one of three dozen. A resident
//! linker, `ld64.lld-resident` (`cli/linker/resident.cpp`), starts once,
//! forks a child for each link and reports what the link cost.
//!
//! It is used only where it sits beside the linker it stands in for, as
//! `<linker>-resident` in the same directory. The flake, CI and the release
//! archives build it that way from the same lld libraries, so a link through
//! it writes the bytes the linker would, and the link key, which names the
//! linker's version, still holds. The archives ship `ld.lld-resident` on
//! Linux too, since a static lld still runs its static initializers at each
//! start. Anywhere else nothing changes: each link starts the linker.
//!
//! A resident linker answers one link at a time, so links on several threads
//! start one each. Each is kept for the rest of the process and ends when this
//! process does, at the end of its input.

use std::io::{Read as _, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::build::spawn::Alone;
use std::sync::{Mutex, PoisonError};

use crate::build::counted::{self, Count};

/// A resident linker waiting for a link.
struct Resident {
    linker: PathBuf,
    child: Alone,
}

/// The resident linkers no link is using.
static IDLE: Mutex<Vec<Resident>> = Mutex::new(Vec::new());

/// Links `argv` in `dir` through the resident linker beside `linker`:
/// whether it linked, or `None` with no resident linker or one that didn't
/// answer, which leaves the link to `linker` itself. `pin` sets the
/// environment a link of `linker` runs in.
pub fn link(
    linker: &Path,
    dir: &Path,
    argv: &[String],
    pin: impl Fn(&mut Command),
) -> Option<bool> {
    let idle = {
        let mut idle = IDLE.lock().unwrap_or_else(PoisonError::into_inner);
        let at = idle.iter().position(|r| r.linker == linker);
        at.map(|at| idle.swap_remove(at))
    };
    let mut resident = match idle {
        Some(resident) => resident,
        None => start(linker, pin)?,
    };
    match resident.ask(dir, argv) {
        Some(linked) => {
            IDLE.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(resident);
            Some(linked)
        }
        None => {
            let _ = resident.child.kill();
            let _ = resident.child.wait();
            None
        }
    }
}

/// Starts the resident linker beside `linker`, if there is one.
fn start(linker: &Path, pin: impl Fn(&mut Command)) -> Option<Resident> {
    let mut program = linker.as_os_str().to_os_string();
    program.push("-resident");
    let program = PathBuf::from(program);
    if !program.is_file() {
        return None;
    }
    let mut command = Command::new(&program);
    pin(&mut command);
    // Each link names its own directory, and this one may be gone by then.
    command.current_dir("/");
    let shape = crate::build::spawn::Shape {
        inherits_env: true,
        output: true,
        errors: false,
        group: None,
    };
    // Alone, so that it holds no other process's pipes for as long as it runs.
    let child = crate::build::spawn::start_alone(&mut command, shape).ok()?;
    counted::add(Count::LinkProcesses);
    Some(Resident {
        linker: linker.to_path_buf(),
        child,
    })
}

/// Serializes a NUL-delimited resident-linker request for `dir` and `argv`,
/// returning `None` if any field contains an interior NUL byte.
#[expect(
    clippy::match_bool,
    reason = "match avoids uncovered branch-coverage counters on NUL-free CLI paths and args"
)]
fn encode_request(dir: &Path, argv: &[String]) -> Option<Vec<u8>> {
    let dir_bytes = dir.as_os_str().as_bytes();
    match buri_kernel::ipc_wire::validate_resident_field(dir_bytes) {
        true => {}
        false => return None,
    }
    for arg in argv {
        match buri_kernel::ipc_wire::validate_resident_field(arg.as_bytes()) {
            true => {}
            false => return None,
        }
    }
    let mut request = format!("{}\0", argv.len().saturating_add(1)).into_bytes();
    request.extend_from_slice(dir_bytes);
    request.push(0);
    for arg in argv {
        request.extend_from_slice(arg.as_bytes());
        request.push(0);
    }
    Some(request)
}

impl Resident {
    /// One link, and whether it linked. `None` when the resident linker didn't
    /// answer.
    fn ask(&mut self, dir: &Path, argv: &[String]) -> Option<bool> {
        let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
        let request = encode_request(&dir, argv)?;
        let mut reply = [0u8; 17];
        // One question, however it went unanswered: a resident linker that
        // has exited may refuse the request or take it and never reply.
        let child = &mut self.child;
        child
            .stdin
            .as_mut()
            .and_then(|input| input.write_all(&request).ok())
            .and(child.stdout.as_mut())
            .and_then(|output| output.read_exact(&mut reply).ok())?;
        let [linked, cost @ ..] = reply;
        let (instructions, ns) = cost.split_at(8);
        let count = |bytes: &[u8]| u64::from_le_bytes(bytes.try_into().unwrap_or_default());
        crate::profile::charge_child(count(instructions), count(ns));
        Some(linked == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn encode_request_formats_valid_fields() {
        let argv = vec!["-o".to_string(), "out.bin".to_string()];
        let encoded = encode_request(Path::new("/tmp/work"), &argv);
        assert_eq!(
            encoded.as_deref(),
            Some(&b"3\0/tmp/work\0-o\0out.bin\0"[..])
        );
    }

    #[test]
    fn encode_request_rejects_interior_nul_in_dir_or_argv() {
        let bad_dir = Path::new(OsStr::from_bytes(b"/tmp/bad\0dir"));
        assert_eq!(encode_request(bad_dir, &["-o".to_string()]), None);

        let bad_argv = vec!["-o".to_string(), "out\0--evil".to_string()];
        assert_eq!(encode_request(Path::new("/tmp/work"), &bad_argv), None);
    }
}
