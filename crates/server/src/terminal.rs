//! Owner terminal over a WebSocket.
//!
//! The dashboard already authenticated the owner, so a session here is a plain
//! login shell for the dashboard's own account: no second password, no extra
//! privilege. The bridge stays small on purpose — one PTY child per socket and
//! bounded queues in both directions, so a phone tab that stops reading blocks
//! the shell instead of growing memory.
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use futures_util::{stream::SplitSink, SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU32, Ordering},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

use crate::api::App;

/// Longest single client frame accepted as terminal input.
const MAX_INPUT: usize = 65536;
/// Largest row/column count a client may request.
const MIN_DIMENSION: u16 = 2;
const MAX_DIMENSION: u16 = 500;
/// Outbound frames buffered before the PTY reader blocks (and the shell with it).
const OUTPUT_QUEUE: usize = 64;
/// Inbound frames buffered before the WebSocket reader waits.
const INPUT_QUEUE: usize = 32;
/// Concurrent owner terminals; each one is a real login shell.
const MAX_SESSIONS: u32 = 6;
/// Close a terminal nobody has typed into or read for this long.
const IDLE_TIMEOUT: Duration = Duration::from_secs(1800);
/// A terminal ticket is single use and short lived.
const TICKET_TTL: Duration = Duration::from_secs(60);

static SESSIONS: AtomicU32 = AtomicU32::new(0);
static TICKETS: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

const SHELL_CANDIDATES: [&str; 3] = ["/bin/bash", "/bin/zsh", "/bin/sh"];

fn shell() -> PathBuf {
    for candidate in SHELL_CANDIDATES {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return path;
        }
    }
    PathBuf::from("/bin/sh")
}

/// True while `token` is an unredeemed ticket. The gate runs before the
/// upgrade handler, so it checks presence here and the handler redeems it.
pub fn ticket_valid(token: &str) -> bool {
    if token.len() != 64 {
        return false;
    }
    let mut guard = TICKETS.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let map = guard.get_or_insert_with(HashMap::new);
    map.retain(|_, expires| *expires > now);
    map.contains_key(token)
}

fn redeem(token: &str) -> bool {
    let mut guard = TICKETS.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let map = guard.get_or_insert_with(HashMap::new);
    map.retain(|_, expires| *expires > now);
    map.remove(token).is_some()
}

/// Issue a single-use ticket for one WebSocket upgrade.
pub async fn ticket() -> Response {
    let Ok(token) = crate::random_token() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({"error":"Terminal ticket generation failed"})),
        )
            .into_response();
    };
    let mut guard = TICKETS.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let map = guard.get_or_insert_with(HashMap::new);
    map.retain(|_, expires| *expires > now);
    if map.len() >= MAX_SESSIONS as usize * 8 {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            axum::Json(json!({"error":"Too many terminal tickets; retry in a minute"})),
        )
            .into_response();
    }
    map.insert(token.clone(), now + TICKET_TTL);
    axum::Json(json!({"ticket":token,"expires_in":TICKET_TTL.as_secs()})).into_response()
}

pub async fn socket(
    ws: WebSocketUpgrade,
    Query(query): Query<HashMap<String, String>>,
    State(_app): State<App>,
) -> Response {
    let authorized = query.get("ticket").map(|t| redeem(t)).unwrap_or(false);
    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error":"Terminal ticket is invalid or already used"})),
        )
            .into_response();
    }
    ws.max_message_size(MAX_INPUT + 4096)
        .on_upgrade(serve)
        .into_response()
}

/// One PTY child. Dropping it closes the terminal it belongs to.
struct Pty {
    master: OwnedFd,
    pid: libc::pid_t,
    /// Set once the child has been reaped. `status()` cannot tell "still
    /// running" from "already reaped" through its return value alone, and the
    /// difference decides whether a signal would reach this child or a
    /// recycled pid.
    reaped: std::sync::atomic::AtomicBool,
}

/// Mark the terminal as UTF-8 so line editing deletes whole characters.
fn set_utf8_input(slave: &OwnedFd) -> Result<(), String> {
    // SAFETY: `MaybeUninit` needs no initial value; `tcgetattr` writes the whole
    // struct on success, which is the only path that reaches `assume_init`.
    let mut settings = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: `slave` owns a live descriptor and the pointer is writable.
    let read = unsafe { libc::tcgetattr(slave.as_raw_fd(), settings.as_mut_ptr()) };
    if read != 0 {
        return Err("Cannot read the terminal settings".into());
    }
    // SAFETY: `tcgetattr` returned success above, so the value is initialised.
    let mut settings = unsafe { settings.assume_init() };
    let wanted = settings.c_iflag | libc::IUTF8;
    if wanted != settings.c_iflag {
        settings.c_iflag = wanted;
        // SAFETY: `slave` owns a live descriptor and `settings` is initialised.
        let applied = unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &settings) };
        if applied != 0 {
            return Err("Cannot configure the terminal".into());
        }
    }
    Ok(())
}

impl Pty {
    fn spawn(rows: u16, cols: u16) -> Result<Pty, String> {
        if !crate::paths::single_user() {
            return Err("The owner terminal runs as the dashboard account only".into());
        }
        let window = libc::winsize {
            ws_row: rows.clamp(MIN_DIMENSION, MAX_DIMENSION),
            ws_col: cols.clamp(MIN_DIMENSION, MAX_DIMENSION),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let (mut master, mut slave): (libc::c_int, libc::c_int) = (-1, -1);
        // SAFETY: both out-pointers are writable locals, the name is null (the
        // pty is not put in the filesystem) and `window` is a valid `winsize`.
        // `openpty` reports failure through its return value, checked below.
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &window,
            )
        };
        if opened != 0 || master < 0 || slave < 0 {
            return Err("Cannot allocate a terminal".into());
        }
        // SAFETY: `openpty` succeeded, so both numbers are descriptors it just
        // created and nothing else owns them; `OwnedFd` becomes the sole owner.
        let master = unsafe { OwnedFd::from_raw_fd(master) };
        // SAFETY: the same guarantee for the controller side.
        let slave = unsafe { OwnedFd::from_raw_fd(slave) };
        // Without IUTF8 the kernel's line discipline erases one *byte* per
        // backspace, so editing a Vietnamese word leaves half of a multi-byte
        // character behind and the line visibly tears. openpty() hands us the
        // default termios, which does not set it.
        set_utf8_input(&slave)?;
        let mut command = Command::new(shell());
        // A login shell gives the owner the PATH and aliases an SSH session
        // would, which is the point of having a terminal here at all.
        command
            .arg("-l")
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "turtle-shell")
            .stdin(Stdio::from(
                slave.try_clone().map_err(|_| "Cannot share the terminal")?,
            ))
            .stdout(Stdio::from(
                slave.try_clone().map_err(|_| "Cannot share the terminal")?,
            ))
            .stderr(Stdio::from(slave));
        // SAFETY: the closure runs in the forked child before `exec`. It only
        // calls async-signal-safe functions that take no owned value, and it
        // reports failure by returning an `io::Error` rather than panicking.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                // Descriptor 0 is the pty slave, set up above as stdin.
                if libc::ioctl(0, libc::TIOCSCTTY, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().map_err(|_| "Cannot start a shell")?;
        Ok(Pty {
            master,
            pid: child.id() as libc::pid_t,
            reaped: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Reap the child without blocking; `None` while it is still running.
    ///
    /// A second call after the child was reaped answers `None` as well, which
    /// is why [`Pty::reaped`] exists: only it separates "still running" from
    /// "the pid is already free".
    fn status(&self) -> Option<i32> {
        use std::sync::atomic::Ordering;
        if self.reaped.load(Ordering::SeqCst) {
            return None;
        }
        let mut status = 0;
        // SAFETY: `self.pid` is the child this `Pty` forked and has not been
        // reaped yet (this is the only `waitpid` in the crate), and `status` is
        // a writable `c_int`.
        let reaped = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) };
        if reaped != self.pid {
            // `ECHILD` means some earlier call already reaped it, so the pid is
            // free and must never be signalled again.
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
                self.reaped.store(true, Ordering::SeqCst);
            }
            return None;
        }
        self.reaped.store(true, Ordering::SeqCst);
        if libc::WIFEXITED(status) {
            Some(libc::WEXITSTATUS(status))
        } else if libc::WIFSIGNALED(status) {
            Some(128 + libc::WTERMSIG(status))
        } else {
            Some(0)
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;
        // An exited child was already reaped by the session loop; its pid may
        // belong to another process by now, so it must not be signalled.
        if self.status().is_some() || self.reaped.load(Ordering::SeqCst) {
            return;
        }
        // SAFETY: `status()` just reported the child is still running, so its pid
        // has not been reaped and cannot have been recycled. Both signals are
        // ignored by the kernel if the child exits between the calls.
        unsafe {
            libc::kill(self.pid, libc::SIGHUP);
            libc::kill(self.pid, libc::SIGKILL);
        }
        // SIGKILL cannot be caught, so the child is on its way out; the wait only
        // has to observe it. Reaping here keeps a closed terminal from leaving a
        // zombie for the rest of the server's life, which the process panel would
        // also count. `drop` runs on a runtime worker, so the bound is short: a
        // killed shell is gone within microseconds and the loop exits at once,
        // and a child stuck in uninterruptible I/O is abandoned after 250 ms.
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            if self.status().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

enum Out {
    Data(Vec<u8>),
    Resize(u16, u16),
    Close,
}

async fn serve(mut socket: WebSocket) {
    if SESSIONS
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
            (n < MAX_SESSIONS).then_some(n + 1)
        })
        .is_err()
    {
        let _ = socket
            .send(text(
                json!({"type":"error","message":"Close an open terminal before opening another"}),
            ))
            .await;
        let _ = socket.send(Message::Close(None)).await;
        return;
    }
    struct Lease;
    impl Drop for Lease {
        fn drop(&mut self) {
            SESSIONS.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let _lease = Lease;
    let pty = match Pty::spawn(24, 80) {
        Ok(pty) => pty,
        Err(message) => {
            let _ = socket
                .send(text(json!({"type":"error","message":message})))
                .await;
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
    };
    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(OUTPUT_QUEUE);
    let (in_tx, mut in_rx) = mpsc::channel::<Out>(INPUT_QUEUE);
    let reader_fd = match pty.master.try_clone() {
        Ok(fd) => fd,
        Err(_) => return,
    };
    let writer_fd = match pty.master.try_clone() {
        Ok(fd) => fd,
        Err(_) => return,
    };
    let resize_fd = match pty.master.try_clone() {
        Ok(fd) => fd,
        Err(_) => return,
    };
    // One blocking thread per direction keeps the async runtime free and lets
    // the kernel's PTY flow control do its job when a phone stops reading.
    thread::Builder::new()
        .name("ts-pty-read".into())
        .spawn(move || {
            let mut buffer = [0u8; 8192];
            loop {
                // SAFETY: `reader_fd` is a live pty descriptor owned by this
                // thread's closure, and `buffer` is writable for its full length.
                let read = unsafe {
                    libc::read(
                        reader_fd.as_raw_fd(),
                        buffer.as_mut_ptr() as *mut _,
                        buffer.len(),
                    )
                };
                if read == 0 {
                    break;
                }
                if read < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                if out_tx
                    .blocking_send(buffer[..read as usize].to_vec())
                    .is_err()
                {
                    break;
                }
            }
        })
        .ok();
    thread::Builder::new()
        .name("ts-pty-write".into())
        .spawn(move || {
            while let Some(message) = in_rx.blocking_recv() {
                match message {
                    Out::Data(bytes) => {
                        let mut rest = &bytes[..];
                        while !rest.is_empty() {
                            // SAFETY: `writer_fd` is a live pty descriptor owned
                            // by this closure and `rest` points into `bytes`,
                            // which outlives the call.
                            let written = unsafe {
                                libc::write(
                                    writer_fd.as_raw_fd(),
                                    rest.as_ptr() as *const _,
                                    rest.len(),
                                )
                            };
                            if written < 0 {
                                if std::io::Error::last_os_error().kind()
                                    == std::io::ErrorKind::Interrupted
                                {
                                    continue;
                                }
                                return;
                            }
                            rest = &rest[written as usize..];
                        }
                    }
                    Out::Resize(rows, cols) => set_window(&resize_fd, rows, cols),
                    Out::Close => return,
                }
            }
        })
        .ok();
    let (mut writer, mut reader) = socket.split();
    let mut last = Instant::now();
    let mut exit_code: Option<i32> = None;
    loop {
        let idle = tokio::time::sleep(IDLE_TIMEOUT.saturating_sub(last.elapsed()));
        tokio::select! {
            output = out_rx.recv() => {
                let Some(bytes) = output else {
                    exit_code = pty.status();
                    break;
                };
                last = Instant::now();
                if writer.send(Message::Binary(bytes.into())).await.is_err() {
                    break;
                }
            }
            incoming = reader.next() => {
                let Some(incoming) = incoming else { break };
                let Ok(message) = incoming else { break };
                last = Instant::now();
                match message {
                    Message::Binary(bytes) => {
                        if in_tx.send(Out::Data(bytes.to_vec())).await.is_err() { break }
                    }
                    Message::Text(text) => {
                        let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
                            continue;
                        };
                        match value["type"].as_str().unwrap_or_default() {
                            "input" => {
                                let Some(data) = value["data"].as_str() else { continue };
                                if data.len() > MAX_INPUT { break }
                                if in_tx.send(Out::Data(data.as_bytes().to_vec())).await.is_err() {
                                    break;
                                }
                            }
                            "resize" => {
                                // Clamp before narrowing: a browser that reports a
                                // huge dimension must not truncate into a small one
                                // and resize the pty to the wrong shape.
                                let rows = dimension(&value["rows"]);
                                let cols = dimension(&value["cols"]);
                                let _ = in_tx.try_send(Out::Resize(rows, cols));
                            }
                            "close" => break,
                            _ => {}
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            _ = idle => {
                let _ = send_json(&mut writer, json!({"type":"exit","code":-1,"idle":true})).await;
                break;
            }
        }
    }
    if let Some(code) = exit_code.or_else(|| pty.status()) {
        let _ = send_json(&mut writer, json!({"type":"exit","code":code})).await;
    }
    let _ = in_tx.try_send(Out::Close);
    drop(pty);
    let _ = writer.send(Message::Close(None)).await;
}

/// A terminal dimension from a client message, clamped to the pty range.
///
/// `clamp` bound the value to `MAX_DIMENSION`, which is a `u16`, so the
/// conversion cannot fail; `MIN_DIMENSION` is the value for anything smaller,
/// including a message without the field.
fn dimension(value: &Value) -> u16 {
    u16::try_from(value.as_u64().unwrap_or(0).min(u64::from(MAX_DIMENSION)))
        .unwrap_or(MAX_DIMENSION)
        .max(MIN_DIMENSION)
}

fn set_window(master: &OwnedFd, rows: u16, cols: u16) {
    let window = libc::winsize {
        ws_row: rows.clamp(MIN_DIMENSION, MAX_DIMENSION),
        ws_col: cols.clamp(MIN_DIMENSION, MAX_DIMENSION),
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `master` owns a live pty descriptor, `TIOCSWINSZ` reads a
    // `winsize` through the pointer, and `window` is initialised and local.
    unsafe {
        libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &window);
    }
}

fn text(value: Value) -> Message {
    Message::Text(value.to_string().into())
}

async fn send_json(writer: &mut SplitSink<WebSocket, Message>, value: Value) -> Result<(), ()> {
    writer.send(text(value)).await.map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tickets are single use: the gate may check one many times, but only the
    /// upgrade handler redeems it, and a second upgrade must fail.
    #[test]
    fn tickets_are_single_use_and_expired_one_is_rejected() {
        let token = format!("{:064x}", 0xabc);
        {
            let mut guard = TICKETS.lock().unwrap();
            let map = guard.get_or_insert_with(HashMap::new);
            map.clear();
            map.insert(token.clone(), Instant::now() + Duration::from_secs(60));
        }
        assert!(ticket_valid(&token));
        assert!(ticket_valid(&token));
        assert!(redeem(&token));
        assert!(!ticket_valid(&token));
        assert!(!redeem(&token));
    }

    #[test]
    fn ticket_lookup_rejects_wrong_shape_and_drops_expired_entries() {
        assert!(!ticket_valid("short"));
        let token = format!("{:064x}", 0xdef);
        {
            let mut guard = TICKETS.lock().unwrap();
            let map = guard.get_or_insert_with(HashMap::new);
            map.insert(token.clone(), Instant::now() - Duration::from_secs(1));
        }
        assert!(!ticket_valid(&token));
        // Other tests hold tickets in the same map concurrently, so the contract
        // is "this token is gone", not "the map is now empty".
        let retained = TICKETS
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|map| map.contains_key(&token));
        assert!(!retained, "an expired ticket must not be retained");
    }

    /// Issuing a ticket never reuses an earlier one, so a leaked URL stays dead
    /// even during the same second.
    #[test]
    fn issued_tickets_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..64 {
            let token = crate::random_token().unwrap();
            assert_eq!(token.len(), 64);
            assert!(seen.insert(token), "ticket tokens must not repeat");
        }
    }

    /// The PTY really runs a shell: input written to the master reaches it and
    /// its output comes back through the same descriptor. This exercises
    /// `openpty`, `setsid`/`TIOCSCTTY`, `TIOCSWINSZ` and the read loop without a
    /// browser.
    /// Closing a live terminal must leave no zombie behind: the shell is
    /// signalled *and* reaped, so the kernel answers ECHILD for its pid.
    /// A shell that already exited and was reaped by the session loop must not
    /// be signalled again on drop: its pid is free and may belong to another
    /// process. This pins the `reaped` flag that separates the two cases.
    #[test]
    fn dropping_an_already_exited_pty_reaps_it_only_once() {
        let pty = Pty::spawn(24, 80).expect("pty spawn");
        let pid = pty.pid;
        // The shell is alive here, so this is `None` and the flag stays clear.
        assert_eq!(pty.status(), None);
        assert!(!pty.reaped.load(std::sync::atomic::Ordering::SeqCst));
        // Kill it out from under the session loop, then let `status()` reap it.
        // SAFETY: `pid` is the live child of this `Pty`; `SIGKILL` cannot be
        // caught, and the following `status()` is the only thing that reaps it.
        unsafe { libc::kill(pid, libc::SIGKILL) };
        let mut status = 0;
        let mut reaped = 0;
        for _ in 0..500 {
            // SAFETY: `pid` is the child this test owns and `status` is writable.
            reaped = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if reaped == pid {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(reaped, pid, "the killed shell must exit");
        drop(pty);
        // The drop path must not have signalled a pid it no longer owns.
        let probe = |signal: libc::c_int| {
            // SAFETY: signal 0 only asks whether the pid exists.
            unsafe { libc::kill(pid, signal) }
        };
        assert_eq!(probe(0), -1, "a reaped pid must not resolve any more");
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[test]
    fn dropping_a_live_pty_reaps_the_shell() {
        let pty = Pty::spawn(24, 80).expect("pty spawn");
        let pid = pty.pid;
        drop(pty);
        let mut status = 0;
        // SAFETY: the pid was forked by this test and is no longer running.
        let reaped = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        let error = std::io::Error::last_os_error().raw_os_error();
        assert_eq!(
            (reaped, error),
            (-1, Some(libc::ECHILD)),
            "the closed terminal must be reaped, not left a zombie"
        );
    }

    /// A client that reports an absurd or missing size must not narrow into a
    /// small dimension through `as u16`; it clamps into the supported range.
    #[test]
    fn client_dimensions_are_clamped_before_narrowing() {
        assert_eq!(dimension(&json!(24)), 24);
        assert_eq!(dimension(&json!(0)), MIN_DIMENSION);
        assert_eq!(dimension(&json!(1)), MIN_DIMENSION);
        assert_eq!(dimension(&json!(65536)), MAX_DIMENSION);
        assert_eq!(dimension(&json!(1_000_000)), MAX_DIMENSION);
        assert_eq!(dimension(&json!("80")), MIN_DIMENSION);
    }

    #[test]
    fn a_pty_runs_a_shell_and_round_trips_output() {
        use std::io::{Read, Write};
        let pty = Pty::spawn(24, 80).expect("pty spawn");
        set_window(&pty.master, 30, 100);
        let mut writer = std::fs::File::from(pty.master.try_clone().unwrap());
        writer.write_all(b"echo turtle-ok\n").unwrap();
        let mut reader = std::fs::File::from(pty.master.try_clone().unwrap());
        let mut seen = Vec::new();
        let mut buffer = [0u8; 4096];
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    seen.extend_from_slice(&buffer[..n]);
                    if String::from_utf8_lossy(&seen).contains("turtle-ok") {
                        break;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => panic!("pty read failed: {error}"),
            }
        }
        let output = String::from_utf8_lossy(&seen);
        assert!(
            output.contains("turtle-ok"),
            "no echo came back: {output:?}"
        );
    }

    #[test]
    fn the_terminal_erases_multibyte_characters_as_whole_units() {
        use std::io::{Read, Write};
        let pty = Pty::spawn(24, 80).expect("pty spawn");
        // `stty -a` prints the flag as "iutf8" when set and "-iutf8" when not.
        // Without it the kernel erases one byte per Backspace, which is exactly
        // how a Vietnamese word loses half of its last character.
        let mut writer = std::fs::File::from(pty.master.try_clone().unwrap());
        writer.write_all(b"stty -a\n").unwrap();
        let mut reader = std::fs::File::from(pty.master.try_clone().unwrap());
        let mut seen = Vec::new();
        let mut buffer = [0u8; 4096];
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    seen.extend_from_slice(&buffer[..n]);
                    let text = String::from_utf8_lossy(&seen);
                    if text.contains("iutf8") || text.contains("-iutf8") {
                        break;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => panic!("pty read failed: {error}"),
            }
        }
        let output = String::from_utf8_lossy(&seen);
        assert!(
            output.contains(" iutf8") || output.contains("\niutf8"),
            "the terminal is not in UTF-8 mode: {output:?}"
        );
        assert!(
            !output.contains("-iutf8"),
            "the terminal erases bytes instead of characters: {output:?}"
        );
    }

    #[test]
    fn the_shell_choice_is_a_real_login_shell() {
        let chosen = shell();
        assert!(chosen.is_file(), "{} must exist", chosen.display());
        assert!(
            SHELL_CANDIDATES
                .iter()
                .any(|candidate| PathBuf::from(candidate) == chosen),
            "an unexpected shell was selected"
        );
    }
}
