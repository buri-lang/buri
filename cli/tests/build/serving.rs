//! `buri run` on something that keeps running: what it serves, and what
//! stopping it stops.
//!
//! A page is the one output `run` cannot hand to a process, so what it does
//! instead is build the artifact and serve it. That is a listener, which is why
//! this is a module of its own rather than steps in
//! `repositories/serving/a_page_is_served/CASE.textproto`: a manifest step runs
//! a command to completion, and this command runs until it is stopped. The
//! fixture is shared — the manifest pins the build and the refusals, and this
//! file spawns `buri run` against the same `repo/` and talks to it.
//!
//! The last section is the other half of "runs until it is stopped": a native
//! binary is a *child* of `buri run`, so stopping the command has to stop the
//! program too. Its rows own a socket for the same reason the page rows do — a
//! port that answers after the wrapper is gone is what an orphan looks like
//! from outside.
//!
//! Every row here holds to the rules `cli/tests/README.md` states about a test
//! with a socket in it:
//!
//!   * **the port is the server's own.** A page row asks for `--port=0` and a
//!     program row binds `port: 0`; either way the number is read off the line
//!     the process printed. A test that picks a port and hopes is racing the
//!     pick against the bind.
//!   * **every wait has a deadline, and what is waited for is what was read.**
//!     The announcement, the connect, the request and the reply each carry one,
//!     and the `--watch` row waits for the *rebuilt bytes* to appear rather
//!     than for a length of time somebody guessed at.
//!   * **the reply is read until it is whole.** The server answers
//!     `Connection: close`, so the end of the answer is the peer closing, and
//!     nothing here stops at a byte count the kernel happened to coalesce.
//!   * **a child that stopped is not waited for.** The announcement is waited
//!     on until the child's own standard output closes, so a `buri run` that
//!     refused the invocation fails the row with its status instead of sitting
//!     out the deadline.
//!   * **the child is always stopped, and stopping it is bounded too.**
//!     [`Serving`] stops it on the way out of the row, including the way out a
//!     panic takes, so a failing assertion is a red test rather than a `buri`
//!     left listening. Nothing on that path waits without a bound and nothing
//!     on it joins a reader thread: a program the wrapper orphaned holds the
//!     writing end of these pipes, and a row that waited for that pipe to close
//!     would turn its own failing assertion into a test binary CI has to kill
//!     at the job timeout — a green suite's report going with it.
use crate::harness::*;

use std::io::{BufRead as _, Read as _, Write as _};
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

/// How long any one step may take: the announcement after a cold build, a
/// connect, a request, a reply, or a rebuild landing on disk.
///
/// One number rather than several, and a generous one, because none of these
/// is a measurement — every row asserts on what it read, and the deadline is
/// only there so that a server which never comes up is a failing assertion
/// instead of a job CI has to kill.
const DEADLINE: Duration = Duration::from_secs(180);

/// How long the way out of a row waits for a process to stop before it stops
/// waiting.
///
/// Shorter than [`DEADLINE`] and for the opposite reason: nothing is being
/// asserted here, the row has already said what it found, and what this number
/// bounds is how long a *failing* row takes to report. Long enough that an
/// ordinary shutdown on a loaded machine finishes inside it, and short enough
/// that ten of them are seconds rather than half an hour.
const GRACE: Duration = Duration::from_secs(30);

/// The fixture: the repository the manifest case builds, copied where this
/// process can edit it.
fn page_repo(name: &str) -> Scratch {
    Scratch::copy_of(
        name,
        &tests_dir().join("repositories/serving/a_page_is_served/repo"),
    )
}

// ---------------------------------------------------------------------------
// A `buri run` that is listening
// ---------------------------------------------------------------------------

/// A running `buri run`, with the port it announced.
///
/// The child is killed in `Drop` rather than at the end of each row: a row that
/// fails an assertion leaves through a panic, and a panic that leaked a
/// listening `buri` would take the port with it.
///
/// **`own_group` is what makes that true of a `run` that started a program of
/// its own.** The program inherits these pipes, so a wrapper killed on its own
/// leaves a grandchild holding the writing ends. `running` puts the command in
/// a process group of its own so that the way out of a row can aim at it and at
/// nothing else.
///
/// **The group is not where the program is, though, and that is the whole
/// reason [`Drop`] asks before it kills.** With no terminal in front of it
/// `buri run` gives the program a group of its *own*
/// (`cli/src/commands/run.rs`'s `stopping`), which is what lets it forward a
/// group signal exactly once — so a `SIGKILL` aimed at this row's group reaches
/// the wrapper and stops there. What reaches the program is the wrapper's
/// forwarding, which is what the `SIGTERM` below asks for.
struct Serving {
    child: std::process::Child,
    port: u16,
    own_group: bool,
    said: std::sync::mpsc::Receiver<String>,
    complained: std::sync::mpsc::Receiver<String>,
    readers: Vec<std::thread::JoinHandle<()>>,
}

impl Drop for Serving {
    fn drop(&mut self) {
        // Asked of the child that is still there, and of no other. A `Child`
        // that has been reaped keeps the number it had, and that number is the
        // operating system's to hand out again — so a row that already waited
        // for its wrapper signals nothing here.
        let alive = matches!(self.child.try_wait(), Ok(None));
        if let (true, Ok(pid)) = (alive, i32::try_from(self.child.id())) {
            // **The wrapper is asked before it is killed.** For a program it
            // started, asking is the only thing that reaches it: a `SIGTERM`
            // here is forwarded to a program in a group this row cannot name,
            // and a `SIGKILL` is not forwarded at all. A page server asked
            // stops through its normal exit, as a reader's Ctrl-C stops it.
            // SAFETY: an ordinary `kill` on this row's own child.
            unsafe { kill(pid, SIGTERM) };
            let _ = until(GRACE, || self.child.try_wait().ok().flatten());
            if self.own_group {
                // SAFETY: the process group `running` made for this row.
                unsafe { kill(-pid, SIGKILL) };
            }
            let _ = self.child.kill();
            let _ = until(GRACE, || self.child.try_wait().ok().flatten());
        }
        while self.said.try_recv().is_ok() {}
        while self.complained.try_recv().is_ok() {}
        // **Dropped rather than joined, and that is the difference between a
        // failing row and a job CI has to kill.** A reader finishes when the
        // last writer closes the pipe, and a program the wrapper orphaned still
        // holds one; joining on that is a test binary that never ends and a
        // suite whose report is never printed. The row's own panic is the
        // report, and these threads are the process's to end.
        self.readers.clear();
    }
}

impl Serving {
    /// The first line the child writes to standard output, which is how a row
    /// knows what it started is up.
    ///
    /// **Bounded three ways, and each of them a failing row rather than a
    /// wait.** Standard output closing means the process ended with nothing to
    /// say, which is what a refused invocation looks like from here; the
    /// deadline is what a process that says nothing at all runs into; and the
    /// status of a child that ended is asked for under [`GRACE`] rather than
    /// waited on, because the process holding that pipe open may be one this
    /// row cannot reach. Both endings are a panic, and [`Serving::drop`] is
    /// what stops the row's processes on the way out of one.
    fn first_line(&mut self, what: &str, expected: &str) -> String {
        let said = until(DEADLINE, || match self.said.try_recv() {
            Ok(line) => Some(Some(line)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(None),
        });
        match said {
            Some(Some(line)) => line,
            Some(None) => {
                let status = until(GRACE, || self.child.try_wait().ok().flatten())
                    .map_or_else(|| String::from("still running"), |s| s.to_string());
                panic!("`{what}` stopped without {expected} ({status})")
            }
            None => panic!("`{what}` was still running {DEADLINE:?} later without {expected}"),
        }
    }

    /// Waits for a line on the child's standard error holding `needle`.
    ///
    /// This is how a row waits for a *pass* rather than for a length of time.
    /// A rebuild that fails writes nothing, so there is no file whose bytes a
    /// row could poll for; what says the pass ran is the diagnostic it printed.
    /// Standard error closing means the process ended, which is a failing row
    /// here rather than a wait that runs out the deadline.
    fn complained_about(&self, needle: &str) {
        let mut seen: Vec<String> = Vec::new();
        let found = until(DEADLINE, || loop {
            match self.complained.try_recv() {
                Ok(line) => {
                    let hit = line.contains(needle);
                    seen.push(line);
                    if hit {
                        return Some(true);
                    }
                }
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return Some(false),
            }
        });
        match found {
            Some(true) => {}
            Some(false) => panic!(
                "the server stopped without saying {needle:?}; it said:\n{}",
                indent(&seen.join("\n"))
            ),
            None => panic!(
                "nothing on standard error held {needle:?} within {DEADLINE:?}; it said:\n{}",
                indent(&seen.join("\n"))
            ),
        }
    }
}

/// Reads a pipe a line at a time onto a channel.
///
/// Every line is echoed as it is read, because standard error used to be
/// inherited and a failing row is still owed what the child said about itself.
fn lines(
    pipe: impl std::io::Read + Send + 'static,
) -> (
    std::sync::mpsc::Receiver<String>,
    std::thread::JoinHandle<()>,
) {
    let (sending, received) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in std::io::BufReader::new(pipe).lines() {
            let Ok(line) = line else { return };
            eprintln!("{line}");
            if sending.send(line).is_err() {
                return;
            }
        }
    });
    (received, reader)
}

/// Spawns `buri run <target> --port=0 [extra]` in `scratch` and waits for the
/// line it prints when it is listening.
///
/// The line is the whole of the handshake, and it is the command's contract:
/// the address is printed once, on standard output, before anything blocks.
/// Under `--watch` it is printed after the declared set has been stamped, so a
/// row that edits a file the moment it has read this line is editing on the far
/// side of that stamp rather than racing it.
fn serving(scratch: &Scratch, target: &str, extra: &[&str]) -> Serving {
    serving_with(scratch, target, extra, |_| {})
}

/// [`serving`], with the command handed to `with` before it starts.
fn serving_with(
    scratch: &Scratch,
    target: &str,
    extra: &[&str],
    with: impl FnOnce(&mut std::process::Command),
) -> Serving {
    let mut command = buri_command();
    command
        .current_dir(&scratch.root)
        .arg("run")
        .arg(target)
        .arg("--port=0")
        .args(extra)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    with(&mut command);
    let mut child = command.spawn().expect("buri starts");
    let (said, reading_out) = lines(child.stdout.take().expect("a piped stdout"));
    let (complained, reading_err) = lines(child.stderr.take().expect("a piped stderr"));

    // The child is handed over before it is waited on, so that the wait's own
    // panic leaves through [`Serving::drop`] and stops what this spawned.
    let mut serving = Serving {
        child,
        port: 0,
        own_group: false,
        said,
        complained,
        readers: vec![reading_out, reading_err],
    };
    let announced = serving.first_line(&format!("buri run {target}"), "announcing an address");
    serving.port = port_in(&announced);
    serving
}

/// The port out of `serving //cmd/site on http://127.0.0.1:<port>/`.
///
/// Parsed rather than matched loosely, so a line that stopped carrying an
/// address fails here with the line in the message.
fn port_in(line: &str) -> u16 {
    let address = line
        .rsplit_once("http://127.0.0.1:")
        .unwrap_or_else(|| panic!("no loopback address in the announcement: {line:?}"))
        .1;
    let digits: String = address.chars().take_while(char::is_ascii_digit).collect();
    let port: u16 = digits
        .parse()
        .unwrap_or_else(|e| panic!("no port in the announcement {line:?}: {e}"));
    assert!(
        port > 0,
        "the announcement carries port 0, which is what was asked for: {line:?}"
    );
    port
}

/// Polls `read` until it answers, or the deadline passes.
fn until<T>(within: Duration, mut read: impl FnMut() -> Option<T>) -> Option<T> {
    let stop = Instant::now() + within;
    loop {
        if let Some(found) = read() {
            return Some(found);
        }
        if Instant::now() >= stop {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---------------------------------------------------------------------------
// A client that is not a browser
// ---------------------------------------------------------------------------

/// What came back: the status line, the headers, and the body.
struct Reply {
    status: String,
    headers: String,
    body: String,
}

impl Reply {
    fn ok(&self) -> &Reply {
        assert!(
            self.status.starts_with("HTTP/1.1 200"),
            "not a 200: {}",
            self.status
        );
        self
    }

    fn missing(&self) -> &Reply {
        assert!(
            self.status.starts_with("HTTP/1.1 404"),
            "not a 404: {}",
            self.status
        );
        self
    }

    fn header(&self, name: &str) -> String {
        self.headers
            .lines()
            .find(|l| {
                l.to_ascii_lowercase()
                    .starts_with(&name.to_ascii_lowercase())
            })
            .unwrap_or_else(|| panic!("no {name} header in:\n{}", indent(&self.headers)))
            .trim()
            .to_string()
    }

    fn holds(&self, needle: &str) -> &Reply {
        assert!(
            self.body.contains(needle),
            "the body does not hold {needle:?}:\n{}",
            indent(&self.body)
        );
        self
    }
}

/// The value of the first `name="..."` in a document: the address the browser
/// reads off the markup before it asks for anything.
fn attribute(html: &str, name: &str) -> String {
    let needle = format!("{name}=\"");
    let after = html
        .split_once(needle.as_str())
        .unwrap_or_else(|| panic!("no {name} in the shell:\n{}", indent(html)))
        .1;
    after
        .split_once('"')
        .unwrap_or_else(|| panic!("an unterminated {name} in the shell:\n{}", indent(html)))
        .0
        .to_string()
}

/// The address a browser asks for, having read `reference` in a document it
/// loaded from `base`.
///
/// The whole of the rule: a reference starting with `/` stands as it is, and
/// every other one hangs off the *directory* of the address the document came
/// from — not off the root. So a shell answered at `/a/b` that names
/// `./main.mjs` sends the browser to `/a/main.mjs`.
fn resolved(base: &str, reference: &str) -> String {
    if reference.starts_with('/') {
        return reference.to_string();
    }
    let relative = reference.strip_prefix("./").unwrap_or(reference);
    let directory = base.rsplit_once('/').map_or("/", |(head, _last)| head);
    format!("{directory}/{relative}")
}

/// One `GET`, read until the peer closes.
fn get(port: u16, path: &str) -> Reply {
    ask(
        port,
        &format!("GET {path} HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n"),
        false,
    )
}

/// Sends `request` as it is, then reads the answer until the peer closes.
///
/// `hang_up` closes the writing half once the request is sent, which is what a
/// client does when it has nothing more to say — so a request that never ends
/// its headers still ends.
fn ask(port: u16, request: &str, hang_up: bool) -> Reply {
    let stop = Instant::now() + DEADLINE;
    let at = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut socket = loop {
        match std::net::TcpStream::connect_timeout(&at, DEADLINE) {
            Ok(socket) => break socket,
            Err(e) => {
                assert!(
                    Instant::now() < stop,
                    "could not reach 127.0.0.1:{port}: {e}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    socket.set_read_timeout(Some(DEADLINE)).unwrap();
    socket.set_write_timeout(Some(DEADLINE)).unwrap();
    socket.write_all(request.as_bytes()).unwrap();
    socket.flush().unwrap();
    if hang_up {
        socket.shutdown(std::net::Shutdown::Write).unwrap();
    }
    // To the close rather than to a length: the server says `Connection:
    // close`, so the end of the answer is the end of the stream.
    let mut raw = Vec::new();
    socket.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
    let (status, headers) = head.split_once("\r\n").unwrap_or((head, ""));
    Reply {
        status: status.to_string(),
        headers: headers.to_string(),
        body: body.to_string(),
    }
}

// ---------------------------------------------------------------------------
// What a reader gets
// ---------------------------------------------------------------------------

/// The whole of what a page needs from a local server, in one process: the
/// shell for the address the reader typed, the files beside it as themselves,
/// and a 404 for an asset that is not there.
///
/// **`/` and `/components/button` answer the same shell.** That is the point of
/// the command rather than an implementation detail: the page routes on
/// `web.route(ctx)`, so a deep link has to arrive with the address the reader
/// typed still in the address bar. A server that redirected to `/index.html`
/// would hand the router `/index.html`, and a plain static one would 404 where
/// there is no file.
///
/// **`/main.css` is itself.** The shell links it by name, so a server that
/// answered the shell for *everything* would hand a browser HTML where it asked
/// for a stylesheet — which is why the rule is about what the path names rather
/// than about what happens to be missing.
#[test]
fn a_page_is_served_with_the_shell_for_every_route() {
    let scratch = page_repo("serving-routes");
    let server = serving(&scratch, "//cmd/site", &[]);

    let shell = scratch.read(".buri/out/web/cmd/site/index.html");
    let front = get(server.port, "/");
    front.ok();
    assert_eq!(front.body, shell, "`/` is not the shell on disk");
    assert_eq!(
        front.header("content-type"),
        "Content-Type: text/html; charset=utf-8"
    );
    // A rebuild the browser cannot see is a rebuild that did not happen.
    assert_eq!(front.header("cache-control"), "Cache-Control: no-store");

    let deep = get(server.port, "/components/button");
    deep.ok();
    assert_eq!(deep.body, shell, "a deep link is not the shell");

    // A query string is not part of a path, which is what `Request.path` and
    // the address bar both say, so it is the same page.
    assert_eq!(
        get(server.port, "/components/button?tab=api").ok().body,
        shell
    );

    let styles = get(server.port, "/main.css");
    styles.ok().holds("padding:1rem");
    assert_eq!(
        styles.header("content-type"),
        "Content-Type: text/css; charset=utf-8"
    );

    let module = get(server.port, "/main.mjs");
    module.ok().holds("the front page");
    assert_eq!(
        module.header("content-type"),
        "Content-Type: text/javascript; charset=utf-8"
    );

    // An asset that is not there is missing, not a page. A browser told the
    // stylesheet it asked for is HTML has been lied to.
    get(server.port, "/theme.css").missing();

    // The dot is the whole test, so a route whose last segment holds one is a
    // missing file too, and not the shell.
    get(server.port, "/releases/v1.2").missing();
    get(server.port, "/users/jane.doe").missing();

    // And a path climbing out of the artifact directory is refused rather than
    // normalised: nothing the compiler writes is reached through one.
    get(server.port, "/../../../etc/passwd").missing();
}

/// **The shell a deep link answers asks for files that are there.**
///
/// A reader following a shared link arrives at `/components/button/states`,
/// and the browser resolves every address in the document it got against
/// *that* path rather than against the root. A shell naming `./main.mjs` sends
/// it to `/components/button/main.mjs`, which nothing wrote — so the module
/// never arrives, nothing mounts, and the page is blank with no error anywhere
/// a reader can see it. Deep links are the case the shell-for-every-path rule
/// exists for, so the shell has to name its two companions from the root.
///
/// The addresses are read off the markup rather than written out here, so this
/// asks the question a browser asks: whatever the shell says, is it there?
#[test]
fn a_deep_links_shell_asks_for_the_files_beside_it() {
    let scratch = page_repo("serving-deep");
    let server = serving(&scratch, "//cmd/site", &[]);

    let at = "/components/button/states";
    let shell = get(server.port, at).ok().body.clone();

    let module = resolved(at, &attribute(&shell, "src"));
    get(server.port, &module).ok().holds("the front page");

    let styles = resolved(at, &attribute(&shell, "href"));
    get(server.port, &styles).ok().holds("padding:1rem");
}

/// `--watch` rebuilds on an edit to a declared input, and the next request is
/// answered from what the rebuild wrote.
///
/// The edit is made after the address is announced, which is the boundary the
/// whole loop turns on: under `--watch` the command prints the address once the
/// declared set has been stamped, so an edit on the far side of that line wakes
/// the next pass rather than being absorbed by the stamp.
///
/// What it asserts is the *rebuilt bytes*, polled for until they arrive. The
/// shell is the `index.html` `web` ships, so what moves when a
/// page's source moves is the stylesheet and the module — both are read back
/// here, along with the shell, which has to keep being answered across a
/// rebuild.
#[test]
fn a_watching_run_serves_what_the_rebuild_wrote() {
    let scratch = page_repo("serving-watch");
    let server = serving(&scratch, "//cmd/site", &["--watch"]);

    get(server.port, "/main.css").ok().holds("padding:1rem");
    get(server.port, "/main.mjs").ok().holds("the front page");

    // One write, not two: the loop coalesces a burst into one pass, and two
    // writes could also be two passes — the first of which would have rebuilt
    // half the edit, which is a race between what is asserted below.
    let source = scratch.read("cmd/site/main.buri");
    let edited = source
        .replace(".Rem(1.0)", ".Rem(2.0)")
        .replace("the front page", "the rebuilt front page");
    assert_ne!(edited, source, "the edit changed nothing");
    scratch.write("cmd/site/main.buri", &edited);

    let rebuilt = until(DEADLINE, || {
        let styles = get(server.port, "/main.css");
        styles.body.contains("padding:2rem").then_some(())
    });
    assert!(
        rebuilt.is_some(),
        "the stylesheet was not rebuilt within {DEADLINE:?}"
    );
    get(server.port, "/main.mjs")
        .ok()
        .holds("the rebuilt front page");
    // The same server: a route with no file behind it is still the shell.
    get(server.port, "/components/button")
        .ok()
        .holds("<script type=\"module\" src=\"/main.mjs\"></script>");
}

/// A rebuild that fails leaves the page that was working where it was, and the
/// loop goes on watching the file it could not build.
///
/// This is the signature failure beside
/// [`a_watching_run_serves_what_the_rebuild_wrote`], and it is the half a
/// reader notices: a page you can still reload is better than a blank one, so
/// a broken save may not take the last good build down with it. The two ways
/// to get that wrong are a command that exits — the reader's tab now refuses
/// the connection — and a server left answering out of a directory the failed
/// pass had emptied.
///
/// **The diagnostic is what says the pass ran.** A failed rebuild writes
/// nothing, so there are no new bytes to poll for; the row waits for the error
/// on standard error instead, and everything asserted after it is asserted
/// about a rebuild that has been tried and has failed rather than one that has
/// not started.
///
/// The repair at the end is the other half of "still watching": a loop that
/// dropped the broken file from its input set would never wake for the save
/// that fixes it, and the page would stay at the last good build for ever with
/// nothing said about it.
#[test]
fn a_watching_run_that_cannot_rebuild_keeps_serving_the_last_page() {
    let scratch = page_repo("serving-watch-broken");
    let server = serving(&scratch, "//cmd/site", &["--watch"]);

    let shell = get(server.port, "/").ok().body.clone();
    get(server.port, "/main.mjs").ok().holds("the front page");

    // A name that is not in scope: the file still parses, so the pass gets as
    // far as the checker and the failure is a diagnostic about the program
    // rather than a build file the loop could not read.
    let source = scratch.read("cmd/site/main.buri");
    let broken = source.replace("\"the front page\"", "theFrontPage");
    assert_ne!(broken, source, "the edit changed nothing");
    scratch.write("cmd/site/main.buri", &broken);
    server.complained_about("unknown-name");

    get(server.port, "/main.mjs").ok().holds("the front page");
    assert_eq!(
        get(server.port, "/").ok().body,
        shell,
        "the shell the reader had is gone"
    );

    let repaired = source.replace("the front page", "the repaired front page");
    assert_ne!(repaired, source, "the repair changed nothing");
    scratch.write("cmd/site/main.buri", &repaired);
    let served = until(DEADLINE, || {
        get(server.port, "/main.mjs")
            .body
            .contains("the repaired front page")
            .then_some(())
    });
    assert!(
        served.is_some(),
        "the repair was not served within {DEADLINE:?}"
    );
}

/// A rebuild stops on a file no rule lists, as `buri build` does, and keeps
/// serving the last page. Removing the file lets the next edit through.
#[test]
fn a_watching_run_stops_on_a_file_no_rule_lists() {
    let scratch = page_repo("serving-watch-stray");
    let server = serving(&scratch, "//cmd/site", &["--watch"]);
    get(server.port, "/main.mjs").ok().holds("the front page");

    let source = scratch.read("cmd/site/main.buri");
    let edited = source.replace("the front page", "the edited front page");
    assert_ne!(edited, source, "the edit changed nothing");
    scratch.write(
        "cmd/site/stray.buri",
        "export fn stray(): Int {\n    1\n}\n",
    );
    scratch.write("cmd/site/main.buri", &edited);
    server.complained_about("unused-source");
    get(server.port, "/main.mjs").ok().holds("the front page");

    std::fs::remove_file(scratch.path("cmd/site/stray.buri")).unwrap();
    let repaired = source.replace("the front page", "the repaired front page");
    scratch.write("cmd/site/main.buri", &repaired);
    let served = until(DEADLINE, || {
        get(server.port, "/main.mjs")
            .body
            .contains("the repaired front page")
            .then_some(())
    });
    assert!(
        served.is_some(),
        "the repair was not served within {DEADLINE:?}"
    );
}

/// A binary that declares a page *and* a worker serves the page.
///
/// A worker is called by its platform, once per request, so there is nothing
/// for `run` to start — and a page is the half a person can look at. This is
/// what the `run` row in `repositories/build-files/several_entries` used to
/// assert by exiting 0 with nothing to show for it; here the claim is the
/// answer that came back over a socket.
///
/// What it does not do is put the worker in front of the page. `buri run`
/// answers the `index.html` `web` ships rather than the document `fetch`
/// renders, which is why `cmd/both`'s page mounts instead of resuming.
#[test]
fn a_binary_with_a_worker_beside_its_page_serves_the_page() {
    let scratch = page_repo("serving-both");
    let server = serving(&scratch, "//cmd/both", &[]);

    let shell = scratch.read(".buri/out/web/cmd/both/index.html");
    assert_eq!(
        get(server.port, "/").ok().body,
        shell,
        "`/` is not the page's shell"
    );
    get(server.port, "/main.mjs")
        .ok()
        .holds("both halves, one tree");
}

/// A repository platform that ships an `index.html` among its `assets` is a
/// page too: `buri run` serves its output directory rather than starting the
/// entry, though its `js` file would otherwise make it `entry-not-runnable`.
#[test]
fn a_repository_platform_with_an_index_html_is_served() {
    let scratch = Scratch::copy_of(
        "serving-repository",
        &tests_dir().join("repositories/serving/a_page_is_served/repo"),
    );
    scratch.write(
        "platform/kiosk/BUILD.buri",
        "platform {\n    entry {\n        name: \"main\"\n        backend: JS\n        js: \"main.mjs\"\n    }\n    assets: [\"index.html\"]\n}\n",
    );
    scratch.write(
        "platform/kiosk/platform.buri",
        "from \"platform/host\" import { HostAllocator, HostStdout };\n\n\
         export struct KioskHost {\n    export alloc: HostAllocator,\n    export stdout: HostStdout,\n}\n\n\
         export fn main(host: KioskHost): Result<(), Str>;\n",
    );
    scratch.write(
        "platform/kiosk/main.mjs",
        "import { main } from \"buri:program\";\nawait main();\n",
    );
    scratch.write("platform/kiosk/index.html", "<!doctype html>\n<title>kiosk</title>\n<script type=\"module\" src=\"/main.mjs\"></script>\n");
    scratch.write(
        "cmd/kiosk/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"//platform/kiosk\" }]\n}\n",
    );
    scratch.write(
        "cmd/kiosk/main.buri",
        "from \"core/io\" import * as io;\nfrom \"platform/effect\" import { Stdout };\n\
         from \"//platform/kiosk\" import { KioskHost };\n\n\
         export fn main(host: KioskHost): Result<(), Str> {\n    \
         let _ = io.println(context { Stdout: host.stdout }, \"the kiosk\").ignore();\n    .Ok(())\n}\n",
    );
    let server = serving(&scratch, "//cmd/kiosk", &[]);

    let front = get(server.port, "/somewhere/deep");
    front.ok().holds("<title>kiosk</title>");
    assert_eq!(
        front.header("content-type"),
        "Content-Type: text/html; charset=utf-8"
    );
    get(server.port, "/main.mjs").ok().holds("the kiosk");
}

/// A page platform with two entries serves both: `buri run` builds every
/// entry into the directory before it answers, so the page can load the
/// second entry's module as well as its own.
#[test]
fn a_page_platform_with_two_entries_serves_both() {
    let scratch = Scratch::copy_of(
        "serving-two-entries",
        &tests_dir().join("repositories/serving/a_page_is_served/repo"),
    );
    scratch.write(
        "platform/kiosk/BUILD.buri",
        "platform {\n    entry {\n        name: \"main\"\n        backend: JS\n        js: \"main.mjs\"\n    }\n    \
         entry {\n        name: \"helper\"\n        backend: JS\n        js: \"helper.mjs\"\n    }\n    \
         assets: [\"index.html\"]\n}\n",
    );
    scratch.write(
        "platform/kiosk/platform.buri",
        "from \"platform/host\" import { HostAllocator, HostStdout };\n\n\
         export struct KioskHost {\n    export alloc: HostAllocator,\n    export stdout: HostStdout,\n}\n\n\
         export fn main(host: KioskHost): Result<(), Str>;\n\
         export fn helper(host: KioskHost, name: Str): Str;\n",
    );
    scratch.write(
        "platform/kiosk/main.mjs",
        "import { main } from \"buri:program\";\nawait main();\n",
    );
    scratch.write(
        "platform/kiosk/helper.mjs",
        "import { helper } from \"buri:program\";\nexport const called = \"the helper file\";\nexport default helper;\n",
    );
    scratch.write("platform/kiosk/index.html", "<!doctype html>\n<title>kiosk</title>\n<script type=\"module\" src=\"/main.mjs\"></script>\n");
    scratch.write(
        "cmd/kiosk/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"//platform/kiosk\" }]\n}\n",
    );
    scratch.write(
        "cmd/kiosk/main.buri",
        "from \"core/io\" import * as io;\nfrom \"platform/effect\" import { Stdout };\n\
         from \"//platform/kiosk\" import { KioskHost };\n\n\
         export fn main(host: KioskHost): Result<(), Str> {\n    \
         let _ = io.println(context { Stdout: host.stdout }, \"the kiosk\").ignore();\n    .Ok(())\n}\n\n\
         export fn helper(host: KioskHost, name: Str): Str {\n    name\n}\n",
    );
    let server = serving(&scratch, "//cmd/kiosk", &[]);

    get(server.port, "/main.mjs").ok().holds("the kiosk");
    get(server.port, "/helper.mjs")
        .ok()
        .holds("the helper file");
}

/// A port something else is already on is a refusal naming it, rather than a
/// command that came up somewhere the reader was not told about.
#[test]
fn a_port_already_taken_is_refused_by_name() {
    let scratch = page_repo("serving-taken");
    let held = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a loopback port");
    let port = held.local_addr().expect("a bound address").port();

    let run = scratch.run(&["run", "//cmd/site", &format!("--port={port}")]);
    run.exits(2)
        .says(&format!("cannot listen on 127.0.0.1:{port}"))
        .says("--port=0");
    drop(held);
}

/// What a client that is not a browser gets: `HEAD` is the answer without its
/// body, every other method is refused, and a path is read the way a browser
/// writes one — escapes decoded, empty and `.` segments skipped, a stray `%`
/// kept as it is.
///
/// **A path that could name something outside the artifact is missing**,
/// however it is spelled: `..` written out or escaped, and a backslash, which
/// is a separator on the one platform where a path could climb with it.
#[test]
fn a_request_is_read_the_way_a_browser_writes_it() {
    let scratch = page_repo("serving-requests");
    let server = serving(&scratch, "//cmd/site", &[]);
    let shell = scratch.read(".buri/out/web/cmd/site/index.html");

    let head = ask(server.port, "HEAD / HTTP/1.1\r\n\r\n", false);
    head.ok();
    assert_eq!(head.body, "", "`HEAD` answered with a body");
    assert_eq!(
        head.header("content-length"),
        format!("Content-Length: {}", shell.len())
    );
    let head = ask(server.port, "HEAD /theme.css HTTP/1.1\r\n\r\n", false);
    head.missing();
    assert_eq!(
        head.body, "",
        "`HEAD` of a missing file answered with a body"
    );

    let post = ask(
        server.port,
        "POST / HTTP/1.1\r\ncontent-length: 0\r\n\r\n",
        false,
    );
    assert!(
        post.status.starts_with("HTTP/1.1 405"),
        "not a 405: {}",
        post.status
    );
    // Nothing at all is not a method either.
    let nothing = ask(server.port, "", true);
    assert!(
        nothing.status.starts_with("HTTP/1.1 405"),
        "not a 405: {}",
        nothing.status
    );

    for path in ["/./main.css", "//main.css", "/main%2Ecss"] {
        get(server.port, path).ok().holds("padding:1rem");
    }
    // A `%` with no two hex digits after it is kept, and neither path names a
    // file, so both are routes.
    for path in ["/%zz", "/100%"] {
        assert_eq!(
            get(server.port, path).ok().body,
            shell,
            "{path} is not the shell"
        );
    }
    // A request line with no path asks for the front page.
    assert_eq!(ask(server.port, "GET\r\n\r\n", false).ok().body, shell);
    // A client that hangs up before the blank line still gets its answer.
    ask(
        server.port,
        "GET /main.css HTTP/1.1\r\nhost: 127.0.0.1\r\n",
        true,
    )
    .ok()
    .holds("padding:1rem");

    for path in [
        "/a\\b",
        "/%5Cmain.css",
        "/%2e%2e/x",
        "/%2E%2E/%2E%2E/etc/passwd",
    ] {
        get(server.port, path).missing();
    }
}

/// A page whose `index.html` is gone by the time the server would answer it is
/// a refusal naming the file, rather than a server answering 404 for every
/// route.
///
/// A build that wrote the page and then lost it is the only way here, so the
/// row holds `buri run` between the two and deletes the file there.
#[test]
fn a_page_with_no_shell_is_refused_by_name() {
    let scratch = page_repo("serving-no-shell");
    let held = crate::held::Held::new("serving-no-shell");
    held.hold("page-built", 1);
    let mut child = held.start(&scratch, &["run", "//cmd/site", "--port=0"]);
    held.at("page-built", 1, || {
        std::fs::remove_file(scratch.path(".buri/out/web/cmd/site/index.html")).unwrap();
    });
    let status = until(DEADLINE, || child.try_wait().ok().flatten());
    let Some(status) = status else {
        let _ = child.kill();
        panic!(
            "`buri run` was still running {DEADLINE:?} later:\n{}",
            held.printed()
        )
    };
    let printed = held.printed();
    assert_eq!(
        status.code(),
        Some(2),
        "`buri run` ended {status}:\n{printed}"
    );
    for needle in [
        "//cmd/site has no page to serve",
        "index.html is not there",
        "buri build //cmd/site",
    ] {
        assert!(
            printed.contains(needle),
            "the refusal does not say {needle:?}:\n{printed}"
        );
    }
}

/// **A rebuild the build files themselves stop is a stall, not an exit.** Each
/// of these is a save half-way through an edit, and the page the reader has
/// open stays up while it lasts: a build file that does not parse, a binary
/// that no longer declares a page, and a repository root that is gone for a
/// moment. The diagnostic is what says each pass ran, and the repair at the end
/// is what says the loop kept watching through all three.
#[test]
fn a_watching_run_rides_out_broken_build_files() {
    let scratch = page_repo("serving-watch-build-files");
    let server = serving(&scratch, "//cmd/site", &["--watch"]);
    get(server.port, "/main.mjs").ok().holds("the front page");
    let build = scratch.read("cmd/site/BUILD.buri");
    let repo = scratch.read("REPO.buri");

    scratch.write("cmd/site/BUILD.buri", "binary {\n    outputs: [\n");
    server.complained_about("error");
    get(server.port, "/main.mjs").ok().holds("the front page");

    scratch.write(
        "cmd/site/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"node\" }]\n}\n",
    );
    server.complained_about("no longer names one page");
    get(server.port, "/main.mjs").ok().holds("the front page");

    scratch.write("cmd/site/BUILD.buri", &build);
    std::fs::remove_file(scratch.path("REPO.buri")).unwrap();
    server.complained_about("cannot read REPO.buri");
    get(server.port, "/main.mjs").ok().holds("the front page");

    scratch.write("REPO.buri", &repo);
    let source = scratch.read("cmd/site/main.buri");
    scratch.write(
        "cmd/site/main.buri",
        &source.replace("the front page", "the repaired front page"),
    );
    let served = until(DEADLINE, || {
        get(server.port, "/main.mjs")
            .body
            .contains("the repaired front page")
            .then_some(())
    });
    assert!(
        served.is_some(),
        "the repair was not served within {DEADLINE:?}"
    );
}

// ---------------------------------------------------------------------------
// Stopping a page server
// ---------------------------------------------------------------------------

impl Serving {
    /// Sends `signal` and waits for the server to exit, under [`DEADLINE`].
    fn stopped_by(&mut self, signal: i32) -> std::process::ExitStatus {
        let pid = i32::try_from(self.child.id()).expect("a pid fits an i32");
        // SAFETY: an ordinary `kill` on this row's own child.
        unsafe { kill(pid, signal) };
        until(DEADLINE, || self.child.try_wait().ok().flatten()).unwrap_or_else(|| {
            panic!("the server was still running {DEADLINE:?} after signal {signal}")
        })
    }
}

/// What a server prints when the first signal arrives.
const STOPPING: &str = "signal again to stop now";

/// A page server stops on a signal and exits with 128 plus it.
///
/// That is the status a shell shows for an interrupted command, so a script sees
/// what it saw when the signal killed the server outright. What changed is that
/// the server now stops by itself.
#[test]
fn a_page_server_stops_on_a_signal_with_its_status() {
    for (signal, name) in [(SIGTERM, "sigterm"), (SIGINT, "sigint")] {
        let scratch = page_repo(&format!("serving-stop-{name}"));
        let mut server = serving(&scratch, "//cmd/site", &[]);
        get(server.port, "/").ok();
        let status = server.stopped_by(signal);
        assert_eq!(
            status.code(),
            Some(128 + signal),
            "{name}: the server ended {status}"
        );
    }
}

/// A page server under `--watch` whose first rebuild raises `signals` partway
/// through itself, and the edit that starts that rebuild.
///
/// The rebuild raises them itself ([`crate::held::Held::raise`]), so each one
/// lands in the middle of a rebuild every time. Waiting for something to open
/// the source can't tell the rebuild from any other reader: a signal sent once
/// some other process had it open reached a server still waiting between
/// sweeps, which stopped without rebuilding.
fn signalled_mid_rebuild(name: &str, signals: &[u8]) -> (Scratch, crate::held::Held, Serving) {
    let scratch = page_repo(name);
    let held = crate::held::Held::new(name);
    held.raise("rebuilding", 1, signals);
    let server = serving_with(&scratch, "//cmd/site", &["--watch"], |command| {
        command.env("BURI_HOLD", held.dir());
    });
    let source = scratch.read("cmd/site/main.buri");
    let edited = source.replace("the front page", "the finished front page");
    assert_ne!(edited, source, "the edit changed nothing");
    // Written beside it and renamed over it, so no sweep sees half an edit.
    scratch.write("cmd/site/main.edited", &edited);
    std::fs::rename(
        scratch.path("cmd/site/main.edited"),
        scratch.path("cmd/site/main.buri"),
    )
    .unwrap();
    (scratch, held, server)
}

/// Whether anything the rebuilds wrote under `.buri/out` holds `needle`.
fn built_holds(scratch: &Scratch, needle: &str) -> bool {
    fn walk(dir: &std::path::Path, needle: &str) -> bool {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, needle)
                } else {
                    std::fs::read_to_string(&path).is_ok_and(|text| text.contains(needle))
                }
            })
    }
    walk(&scratch.path(".buri/out"), needle)
}

/// Under `--watch`, a rebuild that is running when the signal arrives finishes,
/// and then the server stops with 128 plus the signal.
#[test]
fn a_rebuild_in_progress_finishes_before_the_server_stops() {
    let (scratch, _held, mut server) =
        signalled_mid_rebuild("serving-stop-mid-rebuild", &[SIGTERM as u8]);
    server.complained_about(STOPPING);

    let status = until(DEADLINE, || server.child.try_wait().ok().flatten())
        .unwrap_or_else(|| panic!("the server was still running {DEADLINE:?} after the rebuild"));
    assert_eq!(
        status.code(),
        Some(128 + SIGTERM),
        "the server ended {status}"
    );
    assert!(
        built_holds(&scratch, "the finished front page"),
        "the server stopped before the rebuild it was in finished"
    );
}

/// A second signal stops the server at once, rebuild or not.
#[test]
fn a_second_signal_stops_the_server_at_once() {
    use std::os::unix::process::ExitStatusExt as _;
    let (scratch, _held, mut server) =
        signalled_mid_rebuild("serving-stop-twice", &[SIGTERM as u8, SIGTERM as u8]);
    server.complained_about(STOPPING);
    let status = until(DEADLINE, || server.child.try_wait().ok().flatten())
        .unwrap_or_else(|| panic!("the server was still running {DEADLINE:?} after two signals"));
    assert_eq!(
        status.signal(),
        Some(SIGTERM),
        "the second signal did not stop the server: {status}"
    );
    assert!(
        !built_holds(&scratch, "the finished front page"),
        "the server finished the rebuild the second signal arrived in"
    );
}

// ---------------------------------------------------------------------------
// Stopping what `buri run` started
// ---------------------------------------------------------------------------

/// `SIGINT` — a person at a terminal — and `SIGTERM` — a supervisor, a
/// container runtime, an `init`. Two and fifteen on both platforms this suite
/// runs on; `cli/runtime/net.rs`'s `shutdown` module writes the same two
/// numbers on the other side of the C ABI.
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
/// `SIGKILL`, which is how [`Serving`] ends a row's process group whatever
/// state the row left it in.
const SIGKILL: i32 = 9;

// The two calls this file makes into the C library, declared rather than
// depended on — `cli/tests/native/shared.rs`'s `kill` block is the precedent,
// and the argument is the same one: a dependency for a declaration is a
// dependency.
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn setpgid(pid: i32, pgid: i32) -> i32;
}

/// A server that cannot stop on its own, so the only thing that can end it is a
/// signal.
///
/// No `requestLimit` and no `idleTimeout`: the two fields that let
/// `native::shared`'s fixtures finish are deliberately absent, so a `main` that
/// returned `.Ok(())` can only have come from the drain a signal started. The
/// port is printed before `run` blocks, which is the runtime's promise rather
/// than this fixture's trick.
const SERVER: &str = r#"from "platform/effect" import { Allocator, Listen, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/net/http" import * as http;
from "core/net/server" import * as server;
from "core/time" import * as time;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Listen: host.listen,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };
  let plan = server.Server {
    port: 0,
    onRequest: fn(c, request) => http.text(c, request.path()),
    drain: .Some(time.milliseconds(10000)),
  };
  match (server.bind(ctx, plan)) {
    .Err(e) => .Err(server.errorText(e)),
    .Ok(listener) => {
      let _ = io.println(ctx, "port ${listener.port}").ignore();
      match (server.run(ctx, listener, plan)) {
        .Err(e) => .Err(server.errorText(e)),
        .Ok(_ok) => .Ok(()),
      }
    },
  }
}
"#;

/// A program that catches nothing, so a signal it is sent ends it the operating
/// system's way. It opens no port, and `up` is how a row knows it is running.
const SLEEPER: &str = r#"from "platform/effect" import { Clock, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/time" import * as time;

fn forever<C: Clock>(ctx: C): () {
    let _ = time.sleep(ctx, time.seconds(1));
    forever(ctx)
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Clock: host.clock,
        Stdout: host.stdout,
    };
    let _ = io.println(ctx, "up").ignore();
    let _ = forever(ctx);
    .Ok(())
}
"#;

/// The platform a binary here declares, named rather than left to the default:
/// a binary that declares no output builds for JavaScript, and a JavaScript
/// artifact is a module `bun` runs rather than a process `run` starts.
fn native_platform() -> String {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    format!("\"native\", variant: \"{os}-{arch}\"")
}

/// A one-package repository holding `source`, built once so that the rows below
/// spawn a command that only has to start.
///
/// `None` is a host with no native backend — no C toolchain, or a triple no
/// stencil library is built for. A failed build on a host that has one is the
/// program's failure, and `ci::native_program_failed` panics on it.
fn native_repo(name: &str, source: &str) -> Option<Scratch> {
    let scratch = Scratch::repo(name);
    scratch.write(
        "cmd/program/BUILD.buri",
        &format!(
            "binary {{\n    outputs: [{{ platform: {} }}]\n}}\n",
            native_platform()
        ),
    );
    scratch.write("cmd/program/main.buri", source);
    let built = scratch.run(&["build", "//cmd/program"]);
    if built.code != 0 {
        ci::native_program_failed(
            "build::serving",
            "`buri build //cmd/program` failed",
            &indent(&built.all()),
        );
        return None;
    }
    Some(scratch)
}

/// Where a row aims its signal: at `buri run` itself, or at the whole process
/// group it was started in — which is what a terminal does when somebody
/// presses Ctrl-C.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Aim {
    AtTheWrapper,
    AtTheGroup,
}

/// Spawns `buri run //cmd/program` in `scratch` and waits for the first line
/// the program prints, which is how a row knows it is up.
///
/// The command gets a **process group of its own**, always: it is what lets a
/// row aim at a group holding nothing but processes this test started, and it
/// is what lets [`Serving`] clean up after a row that failed.
fn running(scratch: &Scratch) -> (Serving, String) {
    let mut serving = started(scratch, |command| {
        use std::os::unix::process::CommandExt as _;
        // SAFETY: `setpgid` is on POSIX's async-signal-safe list, which is the
        // whole of what a `pre_exec` closure may call.
        unsafe {
            command.pre_exec(|| {
                setpgid(0, 0);
                Ok(())
            })
        };
    });
    let first = serving.first_line("buri run //cmd/program", "starting the program");
    (serving, first)
}

/// Spawns `buri run //cmd/program` in `scratch`, set up by `with`, which puts
/// it in a process group of its own.
fn started(scratch: &Scratch, with: impl FnOnce(&mut std::process::Command)) -> Serving {
    let mut command = buri_command();
    command
        .current_dir(&scratch.root)
        .arg("run")
        .arg("//cmd/program")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    with(&mut command);
    let mut child = command.spawn().expect("buri starts");
    let (said, reading_out) = lines(child.stdout.take().expect("a piped stdout"));
    let (complained, reading_err) = lines(child.stderr.take().expect("a piped stderr"));

    // As in `serving`: the child belongs to a [`Serving`] before anything waits
    // on it, so that a wait which gives up stops the row's processes on its way
    // out rather than leaving them to CI.
    Serving {
        child,
        port: 0,
        own_group: true,
        said,
        complained,
        readers: vec![reading_out, reading_err],
    }
}

/// The port out of the program's own `port <n>` line.
fn announced_port(line: &str) -> u16 {
    line.strip_prefix("port ")
        .and_then(|digits| digits.trim().parse().ok())
        .unwrap_or_else(|| panic!("no port in the program's first line: {line:?}"))
}

/// Sends one signal to a process this test started, and to nothing else.
///
/// A negative pid is the process group of that number, which is how a terminal
/// signals a job — and the group is one [`running`] made, so it holds this
/// row's `buri run` and its child and nothing besides.
fn signal(server: &Serving, aim: Aim, sig: i32) {
    let pid = i32::try_from(server.child.id()).expect("a process id");
    let target = if aim == Aim::AtTheGroup { -pid } else { pid };
    // SAFETY: an ordinary `kill` on this row's own child, or on the process
    // group `running` put it in.
    let sent = unsafe { kill(target, sig) };
    assert_eq!(sent, 0, "could not signal {target} with {sig}");
}

/// Waits for `buri run` to stop, and answers the status it stopped with.
///
/// Bounded and killed on the way out, for the reason every wait in this file
/// is: a wrapper that will not stop is a failing row with a sentence rather
/// than a job CI has to kill.
fn stopped(server: &mut Serving) -> std::process::ExitStatus {
    let status = until(DEADLINE, || server.child.try_wait().ok().flatten());
    status.unwrap_or_else(|| {
        // Left alive on purpose. [`Serving::drop`] runs on the way out of this
        // panic and asks the wrapper to stop, which is what reaches the
        // program it started; killing it here would take that away and leave
        // an orphan holding a port.
        panic!(
            "`buri run` was still running {DEADLINE:?} after the signal, so the program it \
             started was never told to stop"
        )
    })
}

/// Nothing `buri run` started is still running, so nothing it started can
/// still hold a port.
///
/// Asked once, after `buri run` has been reaped, and that ordering is the
/// assertion: a wrapper that waits for its child before exiting cannot leave a
/// bound port behind it. The witness is the output pipe the program inherited,
/// which ends only once every process holding it has exited. Dialling the port
/// instead raced every concurrent test: once the program let it go, the
/// operating system could hand it to another test's server, which answered.
fn gone(server: &Serving) {
    let ended = until(DEADLINE, || {
        server.readers.iter().all(|r| r.is_finished()).then_some(())
    });
    if ended.is_none() {
        panic!(
            "the output of `buri run` was still open {DEADLINE:?} after it exited, so the \
             program it started is still running and still holding its port"
        );
    }
}

/// **Stopping `buri run` stops the program it started**, and stops it the way a
/// server wants to be stopped.
///
/// The wrapper executes a native binary as a child, so a `SIGTERM` that reaches
/// only the wrapper leaves a server reparented to `init`, still bound to its
/// port and never told to drain (buri-lang/buri#91). What this row reads is
/// exactly that from outside: the command is reaped, and *then* its output must
/// end — output still open is an orphan.
///
/// The status is the other half. A drained server returns `.Ok(())`, so `buri
/// run` has a child that exited 0 to report, and reporting anything else would
/// make a clean stop look like a failure to every script that reads it.
#[test]
fn a_signalled_run_stops_the_server_it_started() {
    let Some(scratch) = native_repo("run-signal", SERVER) else {
        return;
    };
    let (mut server, first) = running(&scratch);
    announced_port(&first);

    signal(&server, Aim::AtTheWrapper, SIGTERM);
    let status = stopped(&mut server);
    assert_eq!(
        status.code(),
        Some(0),
        "`buri run` did not answer with the status its child drained with: {status}"
    );
    gone(&server);
}

/// The signature failure beside it: a signal aimed at the whole process group
/// reaches the program **once**.
///
/// This is Ctrl-C. A terminal sends the signal to every process in the
/// foreground group, so a wrapper that also forwarded it would deliver a second
/// one — and the second is the operating system's, because the runtime restores
/// the default disposition before it drains (`design/native/DECISIONS.md`). A
/// server would then be killed by the keystroke that was meant to start its
/// drain, which is the thing this row exists to catch: `.Ok(())` and exit 0 can
/// only come from a drain that ran.
#[test]
fn a_signal_to_the_whole_group_reaches_the_program_once() {
    let Some(scratch) = native_repo("run-signal-group", SERVER) else {
        return;
    };
    let (mut server, first) = running(&scratch);
    announced_port(&first);

    signal(&server, Aim::AtTheGroup, SIGINT);
    let status = stopped(&mut server);
    assert_eq!(
        status.code(),
        Some(0),
        "the program was killed rather than drained, so it was signalled twice: {status}"
    );
    gone(&server);
}

/// A program that catches nothing is ended by the signal, and `buri run` says
/// so the way a shell does: 128 plus the number.
///
/// `ExitStatus::code` is `None` for a process a signal killed, so a wrapper
/// that passed the code straight through would report the same status for a
/// program that was killed and one that chose to fail.
#[test]
fn a_program_a_signal_ends_is_reported_as_the_signal() {
    let Some(scratch) = native_repo("run-signal-uncaught", SLEEPER) else {
        return;
    };
    let (mut server, first) = running(&scratch);
    assert_eq!(first, "up", "the program did not start");

    signal(&server, Aim::AtTheWrapper, SIGTERM);
    let status = stopped(&mut server);
    assert_eq!(
        status.code(),
        Some(128 + SIGTERM),
        "`buri run` did not report the signal that ended its child: {status}"
    );
}

/// And the page server gives its port back on the same signal.
///
/// It has no child and nothing to drain, so stopping is all there is to it —
/// but a port left bound is the same complaint whichever half of `run` was
/// holding it, and this is the row that says so.
#[test]
fn a_signalled_page_server_gives_up_its_port() {
    let scratch = page_repo("serving-signal");
    let mut server = serving(&scratch, "//cmd/site", &[]);
    let port = server.port;
    get(port, "/").ok();

    signal(&server, Aim::AtTheWrapper, SIGTERM);
    let _ = stopped(&mut server);
    gone(&server);
}

/// **A signal reaches the program whether it lands before `buri run` has
/// started it or after.** One that lands first is kept and sent the moment
/// there is a program. The test raises it in `buri run` at each of the two
/// points ([`crate::held`]), so neither is left to the scheduler.
#[test]
fn a_signal_reaches_the_program_before_or_after_it_starts() {
    let Some(scratch) = native_repo("run-signal-held", SLEEPER) else {
        return;
    };
    for point in ["spawning", "started"] {
        let held = crate::held::Held::new(&format!("run-signal-{point}"));
        held.raise(point, 1, &[SIGTERM as u8]);
        let mut server = started(&scratch, |command| in_own_group(command, &held));
        let status = stopped(&mut server);
        assert_eq!(
            status.code(),
            Some(128 + SIGTERM),
            "{point}: `buri run` did not report the signal that ended its child: {status}"
        );
        gone(&server);
    }
}

/// A program that is gone by the time `buri run` starts it is a refusal saying
/// so, rather than a status nobody can read. The row holds `buri run` just
/// before it starts the program and deletes the program there.
#[test]
fn a_program_gone_before_it_starts_is_refused() {
    let Some(scratch) = native_repo("run-program-gone", SLEEPER) else {
        return;
    };
    let held = crate::held::Held::new("run-program-gone");
    held.hold("spawning", 1);
    let mut child = held.start(&scratch, &["run", "//cmd/program"]);
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    held.at("spawning", 1, || {
        std::fs::remove_file(
            scratch.path(&format!(".buri/out/native/{os}-{arch}/cmd/program/program")),
        )
        .unwrap();
    });
    let Some(status) = until(DEADLINE, || child.try_wait().ok().flatten()) else {
        let _ = child.kill();
        panic!(
            "`buri run` was still running {DEADLINE:?} later:\n{}",
            held.printed()
        )
    };
    let printed = held.printed();
    assert_eq!(
        status.code(),
        Some(2),
        "`buri run` ended {status}:\n{printed}"
    );
    assert!(
        printed.contains("error: cannot execute the artifact"),
        "{printed}"
    );
    assert!(
        !printed.contains("JavaScript runtime"),
        "a native program was blamed on JavaScript:\n{printed}"
    );
}

/// **At a terminal, `buri run` sends on only `SIGTERM`.** The terminal sends
/// Ctrl-C to the whole group, the program included, so a second one from
/// `buri run` would kill the drain the first started. The test raises the
/// `SIGINT` in `buri run` once the program exists, then sends a supervisor's
/// `SIGTERM`, which the program drains on.
#[test]
fn at_a_terminal_only_a_supervisors_signal_is_sent_on() {
    let Some(scratch) = native_repo("run-signal-terminal", SERVER) else {
        return;
    };
    let held = crate::held::Held::new("run-signal-terminal");
    held.raise("started", 1, &[SIGINT as u8]);
    let terminal = Terminal::open();
    let mut server = started(&scratch, |command| terminal.in_front(command, &held));
    let first = server.first_line("buri run //cmd/program", "starting the program");
    get(announced_port(&first), "/").ok();

    signal(&server, Aim::AtTheWrapper, SIGTERM);
    let status = stopped(&mut server);
    assert_eq!(
        status.code(),
        Some(0),
        "the program was not drained once: {status}"
    );
    gone(&server);
}

/// `buri run` in a group of its own, held at `held`.
fn in_own_group(command: &mut std::process::Command, held: &crate::held::Held) {
    use std::os::unix::process::CommandExt as _;
    command.env("BURI_HOLD", held.dir());
    // SAFETY: `setpgid` is on POSIX's async-signal-safe list.
    unsafe {
        command.pre_exec(|| {
            setpgid(0, 0);
            Ok(())
        })
    };
}

/// A pseudo-terminal, for a `buri run` with a terminal in front of it.
struct Terminal {
    /// The side a terminal emulator holds, kept open so the terminal stays.
    _controller: std::fs::File,
    device: std::fs::File,
}

impl Terminal {
    fn open() -> Terminal {
        use std::os::fd::FromRawFd as _;
        unsafe extern "C" {
            fn openpty(
                controller: *mut i32,
                device: *mut i32,
                name: *mut std::ffi::c_char,
                termios: *const std::ffi::c_void,
                size: *const std::ffi::c_void,
            ) -> i32;
        }
        let (mut controller, mut device) = (-1, -1);
        // SAFETY: two out-pointers, and no name, settings or size.
        let opened = unsafe {
            openpty(
                &mut controller,
                &mut device,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        assert_eq!(
            opened,
            0,
            "openpty failed: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: two descriptors `openpty` just opened, owned by nothing else.
        unsafe {
            Terminal {
                _controller: std::fs::File::from_raw_fd(controller),
                device: std::fs::File::from_raw_fd(device),
            }
        }
    }

    /// `buri run` as a terminal's session: its own session and group, with this
    /// terminal as its standard input and controlling terminal, held at `held`.
    fn in_front(&self, command: &mut std::process::Command, held: &crate::held::Held) {
        use std::os::unix::process::CommandExt as _;
        unsafe extern "C" {
            fn setsid() -> i32;
            fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
        }
        const TIOCSCTTY: std::ffi::c_ulong = if cfg!(target_os = "macos") {
            0x2000_7461
        } else {
            0x540E
        };
        command.env("BURI_HOLD", held.dir());
        command.stdin(
            self.device
                .try_clone()
                .expect("a second descriptor for the terminal"),
        );
        // SAFETY: `setsid` and `ioctl` are on POSIX's async-signal-safe list.
        unsafe {
            command.pre_exec(|| {
                if setsid() < 0 || ioctl(0, TIOCSCTTY, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            })
        };
    }
}
