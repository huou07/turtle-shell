//! Root-owned, peer-credential checked control plane. No request contains shell text.
use serde_json::{json, Value};
use std::os::fd::AsRawFd;
use std::os::unix::{
    net::{UnixListener, UnixStream},
    process::CommandExt,
};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
type Result<T> = std::result::Result<T, String>;
pub(crate) const CONTROL_OPERATION_TIMEOUT: Duration = Duration::from_secs(900);

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub(crate) fn dir() -> PathBuf {
    std::env::var_os("TS_CONTROL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::paths::state().join("control"))
}
pub(crate) fn single_user() -> bool {
    crate::paths::single_user()
}
// libpam's own constants, so the callback never spells a wire value twice.
const PAM_SUCCESS: libc::c_int = 0;
const PAM_BUF_ERR: libc::c_int = 5;
const PAM_CONV_ERR: libc::c_int = 19;
const PAM_PROMPT_ECHO_OFF: libc::c_int = 1;
const PAM_PROMPT_ECHO_ON: libc::c_int = 2;
const PAM_ERROR_MSG: libc::c_int = 3;
const PAM_TEXT_INFO: libc::c_int = 4;

#[repr(C)]
struct PamMessage {
    style: libc::c_int,
    msg: *const libc::c_char,
}
#[repr(C)]
struct PamResponse {
    resp: *mut libc::c_char,
    code: libc::c_int,
}
#[repr(C)]
struct PamConv {
    conv: unsafe extern "C" fn(
        libc::c_int,
        *mut *const PamMessage,
        *mut *mut PamResponse,
        *mut libc::c_void,
    ) -> libc::c_int,
    data: *mut libc::c_void,
}
/// PAM conversation callback: libpam hands it `n` messages and expects an
/// array of `n` responses, the first `n` of which it later frees.
///
/// # Safety
///
/// Called by libpam, not by this crate. `msg` must point to `n` readable
/// message pointers, `out` must point to a writable response pointer, and
/// `data` must stay valid for the duration of the call. Every returned array
/// element must be `calloc`-zeroed so libpam's `free` sees a valid pointer.
unsafe extern "C" fn converse(
    n: libc::c_int,
    msg: *mut *const PamMessage,
    out: *mut *mut PamResponse,
    data: *mut libc::c_void,
) -> libc::c_int {
    // PAM_MAX_NUM_MSG: a conversation longer than this is a broken module, not
    // a prompt to serve, and silently allocating for it hides the fault.
    const PAM_MAX_NUM_MSG: libc::c_int = 8;
    if !(1..=PAM_MAX_NUM_MSG).contains(&n) {
        return PAM_CONV_ERR;
    }
    // SAFETY: `calloc` is always sound to call; the result is checked for null
    // before it is used, and every element starts zeroed as libpam expects.
    let array =
        unsafe { libc::calloc(n as usize, std::mem::size_of::<PamResponse>()) } as *mut PamResponse;
    if array.is_null() {
        return PAM_BUF_ERR;
    }
    for i in 0..n as isize {
        // SAFETY: the caller guarantees `msg` points to `n` message pointers.
        let style = unsafe { (**msg.offset(i)).style };
        if style == PAM_PROMPT_ECHO_OFF || style == PAM_PROMPT_ECHO_ON {
            // SAFETY: `array` holds `n` elements, `i < n`, and `strdup` copies
            // the NUL-terminated `data` the caller passed in.
            unsafe {
                (*array.offset(i)).resp = libc::strdup(data as *const libc::c_char);
            }
        } else if style != PAM_ERROR_MSG && style != PAM_TEXT_INFO {
            // SAFETY: `array` came from `calloc` and is freed exactly once.
            unsafe { libc::free(array as *mut _) };
            return PAM_CONV_ERR;
        }
    }
    // SAFETY: the caller guarantees `out` is writable.
    unsafe { *out = array };
    PAM_SUCCESS
}
fn authenticate(v: &Value) -> Result<Value> {
    let expected = crate::owner_account()?;
    if v["username"].as_str() != Some(&expected) {
        return Err("Invalid owner credentials".into());
    }
    let password = v["password"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .ok_or("Invalid owner credentials")?;
    #[cfg(target_os = "linux")]
    // SAFETY: this block opens libpam, resolves four symbols from it, calls them
    // through function pointers typed exactly as PAM declares them, and closes
    // the handle on every path. `lib` is null-checked before use, each symbol is
    // checked before it is transmuted, and the handle is never closed twice.
    unsafe {
        let lib = libc::dlopen(c"libpam.so.0".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return Err("Linux PAM is unavailable".into());
        }
        type Start = unsafe extern "C" fn(
            *const libc::c_char,
            *const libc::c_char,
            *const PamConv,
            *mut *mut libc::c_void,
        ) -> i32;
        type Auth = unsafe extern "C" fn(*mut libc::c_void, i32) -> i32;
        type End = unsafe extern "C" fn(*mut libc::c_void, i32) -> i32;
        for symbol in [
            c"pam_start",
            c"pam_authenticate",
            c"pam_acct_mgmt",
            c"pam_end",
        ] {
            if libc::dlsym(lib, symbol.as_ptr()).is_null() {
                libc::dlclose(lib);
                return Err("Linux PAM interface unavailable".into());
            }
        }
        let start: Start = std::mem::transmute(libc::dlsym(lib, c"pam_start".as_ptr()));
        let auth: Auth = std::mem::transmute(libc::dlsym(lib, c"pam_authenticate".as_ptr()));
        let account: Auth = std::mem::transmute(libc::dlsym(lib, c"pam_acct_mgmt".as_ptr()));
        let end: End = std::mem::transmute(libc::dlsym(lib, c"pam_end".as_ptr()));
        let pw = std::ffi::CString::new(password).map_err(|_| "Invalid owner credentials")?;
        let user = std::ffi::CString::new(expected).map_err(err)?;
        let conv = PamConv {
            conv: converse,
            data: pw.as_ptr() as *mut _,
        };
        let mut handle = std::ptr::null_mut();
        let mut rc = start(c"login".as_ptr(), user.as_ptr(), &conv, &mut handle);
        if rc == 0 {
            rc = auth(handle, 0);
            if rc == 0 {
                rc = account(handle, 0);
            }
            end(handle, rc);
        }
        libc::dlclose(lib);
        if rc != 0 {
            return Err("Invalid owner credentials".into());
        }
    }
    #[cfg(not(target_os = "linux"))]
    return Err("Owner authentication requires Linux PAM".into());
    Ok(json!({"username":v["username"]}))
}
pub(crate) fn actor(v: &Value) -> Result<std::process::Child> {
    let area = v["area"].as_str().unwrap_or("storage");
    let user = if area == "nas" && !single_user() {
        "turtle-shell".to_string()
    } else {
        crate::filer_account()?
    };
    let (uid, gid) = crate::user_ids(&user)?;
    // Storage inherits the owner's actual Unix group rights; workers still drop
    // all supplementary groups in sandbox.rs. Resolve NSS before fork.
    let account = std::ffi::CString::new(user.clone()).map_err(err)?;
    let mut groups = vec![gid; 32];
    let mut count = groups.len() as libc::c_int;
    // SAFETY: `account` is NUL-terminated, `groups` is writable for `count`
    // entries, and the call reports a short buffer through `count`.
    if unsafe { libc::getgrouplist(account.as_ptr(), gid, groups.as_mut_ptr(), &mut count) } < 0 {
        if !(1..=256).contains(&count) {
            return Err("Owner group inventory exceeds the supported bound".into());
        }
        groups.resize(count as usize, gid);
        // SAFETY: `groups` was resized to exactly the `count` entries the call
        // said it needs.
        if unsafe { libc::getgrouplist(account.as_ptr(), gid, groups.as_mut_ptr(), &mut count) } < 0
        {
            return Err("Owner groups unavailable".into());
        }
    }
    groups.truncate(count as usize);
    let mut c = Command::new(std::env::current_exe().map_err(err)?);
    c.arg("fs-actor")
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env(
            "TS_NAS_DIR",
            std::env::var("TS_NAS_DIR").unwrap_or_else(|_| "/var/lib/ts-private/nas".into()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if !single_user() {
        // SAFETY: the closure runs in the forked child before `exec`. It only
        // calls async-signal-safe functions, the group vector it reads outlives
        // the fork, and failure is reported through `io::Error`.
        unsafe {
            c.pre_exec(move || {
                if libc::setgroups(groups.len(), groups.as_ptr()) != 0
                    || libc::setgid(gid) != 0
                    || libc::setuid(uid) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    c.spawn().map_err(err)
}
fn file_request(v: &Value, input: &mut BufReader<UnixStream>) -> Result<()> {
    let mut child = actor(v)?;
    let mut cin = child.stdin.take().ok_or("File actor stdin unavailable")?;
    writeln!(cin, "{}", v).map_err(err)?;
    if v["op"] == "fs_upload" {
        let length = v["length"]
            .as_u64()
            .filter(|n| *n <= 512 * 1024 * 1024)
            .ok_or("Upload limit exceeded")?;
        let _ = std::io::copy(&mut input.take(length), &mut cin);
    }
    drop(cin);
    let mut output = child.stdout.take().ok_or("File actor stdout unavailable")?;
    std::io::copy(&mut output, input.get_mut()).map_err(err)?;
    let _ = child.wait();
    Ok(())
}
fn peer(stream: &UnixStream) -> Result<u32> {
    // SAFETY: `ucred` is plain data, so all-zeroes is a valid initial value.
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of_val(&cred) as libc::socklen_t;
    // SAFETY: `cred` is writable, `len` starts at its size, and `stream` owns a
    // live descriptor; a non-zero return is handled before `cred` is read.
    if unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut _ as *mut _,
            &mut len,
        )
    } != 0
    {
        return Err("Cannot verify kernel peer credentials".into());
    }
    Ok(cred.uid)
}
/// Peer uids allowed to drive the control socket.
///
/// Root and the helper's own account are always allowed. In the packaged layout
/// the helper runs as root while the dashboard runs as the dedicated service
/// account, so that account's uid is the second caller; comparing against the
/// helper's effective uid alone would reject the packaged dashboard and let
/// every control call die without a reply. The sign-in owner is deliberately not
/// in this list: only the account that serves the dashboard needs the socket.
fn allowed_peers(running_as: u32, service: Option<u32>) -> Vec<u32> {
    let mut allowed = vec![0, running_as];
    if let Some(uid) = service {
        allowed.push(uid);
    }
    allowed.sort_unstable();
    allowed.dedup();
    allowed
}

/// [`allowed_peers`] with the ids resolved from the account database.
fn peers() -> Vec<u32> {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    let running_as = unsafe { libc::geteuid() };
    let service = crate::user_ids("turtle-shell").ok().map(|(uid, _)| uid);
    allowed_peers(running_as, service)
}

fn reply(stream: &mut UnixStream, result: Result<Value>) {
    let value = match result {
        Ok(v) => json!({"ok":true,"data":v}),
        Err(e) => json!({"ok":false,"error":e}),
    };
    let _ = writeln!(stream, "{}", value);
}
fn client(stream: UnixStream, lock: &Arc<Mutex<()>>, allowed: &[u32]) {
    let _ = stream.set_read_timeout(Some(CONTROL_OPERATION_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CONTROL_OPERATION_TIMEOUT));
    let uid = match peer(&stream) {
        Ok(u) => u,
        Err(_) => return,
    };
    if !allowed.contains(&uid) {
        return;
    }
    let mut input = BufReader::new(stream);
    let mut line = String::new();
    if input.by_ref().take(131073).read_line(&mut line).is_err() || line.len() > 131072 {
        return;
    }
    let v: Value = match serde_json::from_str(&line) {
        Ok(v) => v,
        Err(_) => return,
    };
    let op = v["op"].as_str().unwrap_or("");
    if op.starts_with("vpn_apps_") {
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        reply(input.get_mut(), crate::vpn_apps::control(op, &v));
        return;
    }
    if op.starts_with("app_logins_") {
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        reply(input.get_mut(), crate::app_logins::control(op, &v));
        return;
    }
    if op.starts_with("fs_") {
        if let Err(e) = file_request(&v, &mut input) {
            reply(input.get_mut(), Err(e));
        }
        return;
    }
    if op == "authenticate" {
        reply(input.get_mut(), authenticate(&v));
        return;
    }
    reply(input.get_mut(), Err("Unsupported control operation".into()));
}
fn listen(path: &Path, mode: u32) -> Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    if path.exists() {
        fs::remove_file(path).map_err(err)?;
    }
    let l = UnixListener::bind(path).map_err(err)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(err)?;
    Ok(l)
}
pub fn run() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let single = single_user();
    fs::create_dir_all(dir()).map_err(err)?;
    fs::set_permissions(dir(), fs::Permissions::from_mode(0o700)).map_err(err)?;
    let admin = crate::paths::admin_socket();
    // `admin_socket()` always returns a path with a parent, so this is a lookup,
    // not a guess; failing here is a clear error instead of a panic at startup.
    let admin_dir = admin
        .parent()
        .ok_or_else(|| "The control socket has no directory".to_string())?;
    fs::create_dir_all(admin_dir).map_err(err)?;
    fs::set_permissions(
        admin_dir,
        fs::Permissions::from_mode(if single { 0o700 } else { 0o755 }),
    )
    .map_err(err)?;
    let listener = listen(&admin, if single { 0o600 } else { 0o660 })?;
    let lock = Arc::new(Mutex::new(()));
    if !single {
        let (_, gid) = crate::user_ids("turtle-shell")?;
        let name = std::ffi::CString::new(admin.as_os_str().as_encoded_bytes()).map_err(err)?;
        // SAFETY: `name` is NUL-terminated and alive across the call, and the
        // socket was just created by `listen`, so the path exists.
        unsafe {
            libc::chown(name.as_ptr(), 0, gid);
        }
    }
    if std::env::var("TS_RELAYS").as_deref() != Ok("false") {
        std::thread::spawn(crate::relays::run);
    }
    let allowed = Arc::new(peers());
    for s in listener.incoming().flatten() {
        let l = lock.clone();
        let allowed = allowed.clone();
        crate::bounded_spawn(move || client(s, &l, &allowed));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The packaged helper runs as root and the dashboard as `turtle-shell`, so
    /// the service account must be accepted even though it is not the helper's
    /// own uid. Admitting every non-root uid is the bug this pins.
    #[test]
    fn allowed_peers_cover_root_the_helper_and_the_service_account() {
        assert_eq!(allowed_peers(0, Some(995)), vec![0, 995]);
        assert_eq!(allowed_peers(1000, Some(995)), vec![0, 995, 1000]);
        assert_eq!(allowed_peers(0, None), vec![0]);
        assert_eq!(allowed_peers(1000, Some(1000)), vec![0, 1000]);
    }
}
