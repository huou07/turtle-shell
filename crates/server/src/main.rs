#[cfg(target_os = "linux")]
mod api;
#[cfg(target_os = "linux")]
mod app_logins;
#[cfg(target_os = "linux")]
mod files;
#[cfg(target_os = "linux")]
mod helper;
#[cfg(target_os = "linux")]
mod lan;
#[cfg(target_os = "linux")]
mod native_proxy;
mod paths;
#[cfg(target_os = "linux")]
mod relays;
mod telemetry;
#[cfg(target_os = "linux")]
mod terminal;
#[cfg(target_os = "linux")]
mod vpn_apps;
use std::{io::Read, path::PathBuf};
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn random_token() -> Result<String, String> {
    let mut bytes = [0; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| "Random source unavailable")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
/// The account that signs in: `TS_OWNER` when set, else the account the process
/// already runs as.
///
/// The packaged install keeps `/var/lib` state for a dedicated service account,
/// so it sets `TS_OWNER`; a single-user install runs as the owner and must not
/// carry any other account's name. Falling back to the effective uid means the
/// same binary is correct on both layouts and on a host whose login is not the
/// one the package was first built for.
pub fn owner_account() -> Result<String, String> {
    if let Some(owner) = std::env::var_os("TS_OWNER") {
        let owner = owner.to_string_lossy().into_owned();
        if !owner.is_empty() {
            return Ok(owner);
        }
    }
    current_account()
}

/// Home directory of the account this process runs as, read from NSS.
///
/// Used only when `HOME` is absent, which happens for a system service that was
/// started without a login environment. Asking the account database keeps the
/// layout correct on a host whose home directory is not under `/home`.
pub fn current_home() -> Option<PathBuf> {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let mut buf = vec![0u8; 16384];
    // SAFETY: an all-zero `passwd` is a valid value; every pointer in it is null.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result = std::ptr::null_mut();
    // SAFETY: `entry` is zeroed and valid for `getpwuid_r` to fill, `buf` is
    // writable for its full length, and both outlive the call.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            &mut entry,
            buf.as_mut_ptr() as *mut _,
            buf.len(),
            &mut result,
        )
    };
    if rc == 0 && !result.is_null() && !entry.pw_dir.is_null() {
        // SAFETY: `pw_dir` points inside `buf`, which is still alive.
        let dir = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) }
            .to_string_lossy()
            .into_owned();
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    None
}

/// The account whose files the filer reads: `TS_FILER_OWNER` when set, else the
/// account the process runs as.
///
/// This is deliberately separate from [`owner_account`]. The sign-in identity and
/// the account that owns Storage are the same person on a normal install, but not
/// in every deployment: a fixture signs in as a throwaway account while the files
/// belong to a group-bearing owner, and a packaged install serves one owner's home
/// from a service account. Collapsing the two made the filer run as the sign-in
/// account and lose every supplementary group the owner had.
pub fn filer_account() -> Result<String, String> {
    // A deployment that splits sign-in from file ownership states the second
    // account; otherwise the owner who signs in is the account that owns the
    // files, which is the single-user and the packaged case alike.
    let configured = std::env::var("TS_FILER_OWNER")
        .ok()
        .or_else(|| std::env::var("TS_OWNER").ok());
    resolve_filer(configured, current_account()?)
}

/// Choose the Storage account from an optional `TS_FILER_OWNER` and the account
/// the process runs as.
///
/// Split out so the two decisions that matter are testable without spawning a
/// process under another uid: a configured name wins, and an unconfigured root
/// process is an error rather than a silent read of everything as root.
fn resolve_filer(configured: Option<String>, running_as: String) -> Result<String, String> {
    match configured {
        Some(owner) if !owner.is_empty() => Ok(owner),
        _ if running_as == "root" => Err("Storage owner account is not configured".into()),
        _ => Ok(running_as),
    }
}

fn current_account() -> Result<String, String> {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let mut buf = vec![0u8; 16384];
    // SAFETY: an all-zero `passwd` is a valid value; every pointer in it is null.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result = std::ptr::null_mut();
    // SAFETY: `entry` is zeroed and valid for `getpwuid_r` to fill, `buf` is
    // writable for its full length, and both outlive the call. Failure is read
    // from `rc`/`result` before `entry` is touched.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            &mut entry,
            buf.as_mut_ptr() as *mut _,
            buf.len(),
            &mut result,
        )
    };
    if rc == 0 && !result.is_null() && !entry.pw_name.is_null() {
        // SAFETY: `pw_name` points inside `buf`, which is still alive, and the
        // lookup above proved it NUL-terminated.
        Ok(unsafe { std::ffi::CStr::from_ptr(entry.pw_name) }
            .to_string_lossy()
            .into_owned())
    } else {
        Err("Owner account is not resolvable".into())
    }
}
pub fn user_ids(name: &str) -> Result<(u32, u32), String> {
    let name = std::ffi::CString::new(name).map_err(|_| "Invalid account")?;
    let mut buf = vec![0u8; 16384];
    // SAFETY: zeroed `passwd` is a valid buffer for `getpwnam_r` to fill; the
    // call reports failure through `rc` and `result`, both checked below.
    // SAFETY: an all-zero `passwd` is a valid value; every pointer in it is null.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result = std::ptr::null_mut();
    // SAFETY: `name` is NUL-terminated and `buf` is writable for `buf.len()`
    // bytes; both outlive the call.
    let rc = unsafe {
        libc::getpwnam_r(
            name.as_ptr(),
            &mut entry,
            buf.as_mut_ptr() as *mut _,
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        Err("Required account is missing".into())
    } else {
        Ok((entry.pw_uid, entry.pw_gid))
    }
}
fn main() {
    if let Err(e) = run() {
        eprintln!("Turtle Shell: {e}");
        std::process::exit(1)
    }
}
#[cfg(not(target_os = "linux"))]
fn run() -> Result<(), String> {
    Err("Turtle Shell host server: Linux is supported; other platforms Coming soon".into())
}
#[cfg(target_os = "linux")]
fn run() -> Result<(), String> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.first().map(String::as_str) {
        Some("helper") => return helper::run(),
        Some("fs-actor") => {
            if let Err(e) = files::actor() {
                if !files::RESPONSE_STARTED.load(std::sync::atomic::Ordering::SeqCst) {
                    println!("{}", serde_json::json!({"ok":false,"error":e}));
                }
                return Err("File operation failed".into());
            }
            return Ok(());
        }
        Some("--help") => {
            println!("Turtle Shell Linux owner dashboard\nRuns the owner dashboard. Run `ts-server helper` for the control service.");
            return Ok(());
        }
        None => {}
        _ => return Err("Turtle Shell: unknown mode".into()),
    }
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    if !["127.0.0.1", "::1", "localhost"].contains(&host.as_str()) {
        return Err("Server binds loopback; root helper provides device-bound VPN relays".into());
    }
    let port = std::env::var("PORT")
        .unwrap_or_else(|_| "8765".into())
        .parse::<u16>()
        .map_err(|_| "Invalid port")?;
    if port == 0 {
        return Err("Port must be nonzero".into());
    }
    let root = static_root(std::env::var_os("STATIC_DIR").map(PathBuf::from));
    if !root.is_dir() {
        return Err("Static files unavailable".into());
    }
    let runtime = tokio::runtime::Runtime::new().map_err(|_| "Async runtime unavailable")?;
    runtime.block_on(async {
        let router = api::app(root)?;
        let listener = tokio::net::TcpListener::bind((
            if host == "localhost" {
                "127.0.0.1"
            } else {
                &host
            },
            port,
        ))
        .await
        .map_err(|_| "Dashboard port is unavailable")?;
        // Reopen the LAN listener when the owner left the NAS switch on, before
        // the first request can ask for its status.
        lan::restore();
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(|_| "HTTP server failed".to_string())
    })
}

/// Shared cap for blocking control clients and relay connections.
pub fn bounded_spawn(task: impl FnOnce() + Send + 'static) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    if ACTIVE
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
            (n < 128).then_some(n + 1)
        })
        .is_err()
    {
        return;
    }
    struct Lease;
    impl Drop for Lease {
        fn drop(&mut self) {
            ACTIVE.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let lease = Lease;
    let _ = std::thread::Builder::new().spawn(move || {
        let _lease = lease;
        task();
    });
}

/// Resolve the directory that holds the dashboard's static files.
///
/// `STATIC_DIR` wins. Without it the search is: `web/static` beside the
/// executable's parent (the release layout ships `bin/` and `web/` as siblings,
/// so a relocated or packaged binary finds its own UI), then the checkout this
/// binary was compiled in. The compiled-in path is last on purpose: it names the
/// build machine, so it is useless wherever the package is installed and on a
/// clean test runner, and making it the primary fallback is what made a locally
/// built binary exit with "Static files unavailable" on a machine that never had
/// that checkout.
fn static_root(configured: Option<PathBuf>) -> PathBuf {
    if let Some(path) = configured {
        return path;
    }
    let beside_binary = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|bin| bin.join("../web/static")));
    if let Some(path) = beside_binary {
        if path.is_dir() {
            return path;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/static")
}

#[cfg(test)]
mod tests {
    use super::{resolve_filer, static_root};
    use std::path::PathBuf;

    #[test]
    fn a_configured_static_root_wins_over_any_guess() {
        let configured = PathBuf::from("/srv/turtle-shell/web/static");
        assert_eq!(static_root(Some(configured.clone())), configured);
    }

    #[test]
    fn an_unconfigured_static_root_prefers_the_layout_beside_the_binary() {
        // The executable here lives in target/debug/deps, so `../web/static`
        // beside its parent does not exist and the checkout is used instead.
        // When it does exist, it must win: that is the packaged layout.
        let guessed = static_root(None);
        assert!(guessed.is_absolute());
        let beside = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join("../web/static");
        assert_eq!(guessed == beside, beside.is_dir());
    }

    #[test]
    fn storage_reads_as_its_configured_owner_not_whatever_the_process_is() {
        // The packaged helper starts as root and drops per request; without a
        // configured owner it would hand Storage to root or to nobody.
        assert_eq!(
            resolve_filer(Some("alice".into()), "root".into()),
            Ok("alice".to_string())
        );
        assert!(resolve_filer(None, "root".into()).is_err());
        assert!(resolve_filer(Some(String::new()), "root".into()).is_err());
        // A single-user install runs as its owner and needs no configuration.
        assert_eq!(resolve_filer(None, "alice".into()), Ok("alice".to_string()));
    }
}
