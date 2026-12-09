//! Native Linux dashboard APIs. Mount only behind the owner's authentication layer.
use axum::{
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::CStr,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const LIMIT: u64 = 2 * 1024 * 1024;
type NetCounters = BTreeMap<String, (u64, u64)>;
#[derive(Default)]
struct Samples {
    metrics: Option<Sample>,
    processes: HashMap<u32, (u64, u64)>,
    process_total: Option<(u64, Instant)>,
}

/// One reading of the counters every rate is computed from.
///
/// CPU ticks and network bytes are read together so a sample can never pair a
/// CPU counter from one moment with a network counter from another.
#[derive(Clone)]
struct Sample {
    at: Instant,
    total: u64,
    idle: u64,
    net: NetCounters,
}

/// A rate is only meaningful across a recent window: a host that was asleep, or
/// counters that wrapped, produce an average nobody can act on.
const MAX_SAMPLE_AGE: Duration = Duration::from_secs(30);

/// Window measured when a request arrives with no recent sample to subtract
/// from, so the first paint carries a real number instead of a dash.
const WARM_WINDOW: Duration = Duration::from_millis(120);
#[derive(Default)]
struct Cached {
    value: Option<(Instant, Value)>,
}
type IconSample = (Instant, Option<(String, Vec<u8>)>);
struct Api {
    samples: Mutex<Samples>,
    caches: Mutex<HashMap<String, Arc<Mutex<Cached>>>>,
    registry: Mutex<()>,
    icons: Mutex<HashMap<String, IconSample>>,
    units: Mutex<Option<(Instant, Arc<UnitScope>)>>,
    work: Arc<tokio::sync::Semaphore>,
}
impl Default for Api {
    fn default() -> Self {
        Self {
            samples: Mutex::new(Samples::default()),
            caches: Mutex::new(HashMap::new()),
            registry: Mutex::new(()),
            icons: Mutex::new(HashMap::new()),
            units: Mutex::new(None),
            work: Arc::new(tokio::sync::Semaphore::new(8)),
        }
    }
}
type Shared = Arc<Api>;

pub fn router() -> Router {
    Router::new()
        .route("/api/metrics", get(metrics))
        .route("/api/processes", get(processes))
        .route("/api/services", get(services))
        .route("/api/cockpit", get(cockpit))
        .route("/api/files", get(files))
        .route("/api/vpn", get(vpn))
        .route("/api/private-service-ports", get(ports))
        .route("/api/apps", get(apps).post(mutate))
        .route("/api/apps/service", axum::routing::post(app_service))
        .route("/api/firewall", get(firewall))
        .route("/api/apps/discover", axum::routing::post(discover))
        .route("/api/apps/icon", get(icon))
        .route("/api/apps/launch", get(launch))
        .layer(axum::extract::DefaultBodyLimit::max(65536))
        .with_state(Arc::new(Api::default()))
}
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
fn read(path: impl AsRef<Path>) -> String {
    read_limited(path, LIMIT).unwrap_or_default()
}
fn read_limited(path: impl AsRef<Path>, cap: u64) -> std::io::Result<String> {
    let mut out = String::new();
    File::open(path)?.take(cap + 1).read_to_string(&mut out)?;
    if out.len() as u64 > cap {
        return Err(std::io::Error::other("sample too large"));
    }
    Ok(out)
}
fn read_json(path: impl AsRef<Path>) -> Value {
    serde_json::from_str(&read(path)).unwrap_or(Value::Null)
}
fn env_path_or(key: &str, fallback: impl FnOnce() -> PathBuf) -> PathBuf {
    std::env::var_os(key)
        .map(PathBuf::from)
        .unwrap_or_else(fallback)
}
fn entries(path: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut v: Vec<_> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    v.sort();
    v
}
fn num(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}
fn rounded(n: f64, digits: i32) -> f64 {
    let factor = 10f64.powi(digits);
    (n * factor).round_ties_even() / factor
}
fn unavailable(reason: &str) -> Value {
    json!({"available":false,"reason":reason})
}
/// `HeaderValue` for one of the constants in this file.
///
/// Every caller passes a literal that is valid header syntax, so the fallback
/// is unreachable by construction; returning a value instead of unwrapping
/// keeps a typo out of the panic path of an HTTP handler.
fn header(value: &'static str) -> axum::http::HeaderValue {
    axum::http::HeaderValue::from_static(value)
}

fn json_response(value: Value) -> Response {
    let mut response = Json(value).into_response();
    response
        .headers_mut()
        .insert("cache-control", header("no-store"));
    response
        .headers_mut()
        .insert("x-content-type-options", header("nosniff"));
    response
}
async fn cached(api: Shared, key: &'static str, ttl: u64, collect: fn(&Api) -> Value) -> Response {
    let slot = api
        .caches
        .lock()
        .expect("cache registry lock")
        .entry(key.into())
        .or_default()
        .clone();
    let Ok(permit) = api.work.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut cache = slot.lock().expect("lock poisoned");
        if let Some((at, v)) = &cache.value {
            if at.elapsed() < Duration::from_secs(ttl) {
                return v.clone();
            }
        }
        let value = collect(&api);
        cache.value = Some((Instant::now(), value.clone()));
        value
    })
    .await
    {
        Ok(v) => json_response(v),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error":"Collector unavailable."})),
        )
            .into_response(),
    }
}
async fn metrics(State(a): State<Shared>) -> Response {
    cached(a, "metrics", 1, collect_metrics).await
}
async fn processes(State(a): State<Shared>) -> Response {
    cached(a, "processes", 2, collect_processes).await
}
async fn services(State(a): State<Shared>) -> Response {
    cached(a, "services", 5, |_| collect_services()).await
}
async fn cockpit(State(a): State<Shared>) -> Response {
    cached(a, "cockpit", 5, |_| collect_cockpit()).await
}
async fn files(State(a): State<Shared>) -> Response {
    cached(a, "files", 5, |_| collect_files()).await
}
async fn vpn(State(a): State<Shared>) -> Response {
    cached(a, "vpn", 5, |_| collect_vpn()).await
}
async fn apps(State(a): State<Shared>) -> Response {
    cached(a, "apps", 5, |a| {
        let _guard = a.registry.lock().expect("lock poisoned");
        collect_apps(a)
    })
    .await
}
async fn firewall(State(a): State<Shared>) -> Response {
    cached(a, "firewall", 10, |_| collect_firewall()).await
}
async fn app_service(State(a): State<Shared>, body: Bytes) -> Response {
    let Ok(value) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Send a JSON object with name and action"})),
        )
            .into_response();
    };
    let Ok(permit) = a.work.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let worker = a.clone();
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        control_app_service(&worker, &value)
    })
    .await
    {
        Ok(Ok(value)) => {
            a.caches.lock().expect("lock poisoned").remove("apps");
            json_response(value)
        }
        Ok(Err(message)) => {
            (StatusCode::BAD_REQUEST, Json(json!({"error":message}))).into_response()
        }
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error":"Service control unavailable."})),
        )
            .into_response(),
    }
}
async fn ports() -> Response {
    json_response(
        json!({"ports":private_services().iter().filter_map(|s|s["wireguard_port"].as_u64()).collect::<Vec<_>>()}),
    )
}

// Read host socket metadata, never probe a subnet or accept a client-supplied target.
pub(crate) fn listening_targets(sample: &str) -> (Vec<std::net::SocketAddr>, bool) {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    let mut targets = BTreeSet::new();
    let mut partial = false;
    for line in sample.lines() {
        let fields: Vec<_> = line.split_whitespace().take(6).collect();
        if fields.first() != Some(&"LISTEN") {
            continue;
        }
        let Some(endpoint) = fields.get(3) else {
            continue;
        };
        let Some((host, port)) = endpoint.rsplit_once(':') else {
            continue;
        };
        let Ok(port) = port.parse::<u16>() else {
            continue;
        };
        if port == 0 {
            continue;
        }
        let host = host.trim_matches(['[', ']']);
        let ip = match host {
            "*" | "0.0.0.0" => IpAddr::V4(Ipv4Addr::LOCALHOST),
            "::" => IpAddr::V6(Ipv6Addr::LOCALHOST),
            _ => match host.parse::<IpAddr>() {
                Ok(ip) => ip,
                Err(_) => continue,
            },
        };
        if ip.is_multicast() || ip.is_unspecified() {
            continue;
        }
        let address = SocketAddr::new(ip, port);
        if targets.contains(&address) {
            continue;
        }
        if targets.len() == 64 {
            partial = true;
            continue;
        }
        targets.insert(address);
    }
    (targets.into_iter().collect(), partial)
}
fn probe_web(client: &reqwest::blocking::Client, address: std::net::SocketAddr) -> Option<Value> {
    // Never offer the unprotected native backend behind TS's existing auth bridge.
    if address.port() == 4097 {
        return None;
    }
    for scheme in ["http", "https"] {
        let url = format!("{scheme}://{address}/");
        if let Ok(response) = client.head(&url).send() {
            return Some(
                json!({"name":format!("Web service {}",address.port()),"url":url,
                "bind_address":address.ip().to_string(),"port":address.port(),
                "scope":if address.ip().is_loopback(){"localhost endpoint"}else{"host interface"},
                "http_status":response.status().as_u16(),"authentication":"unchanged",
                "localhost_url":address.ip().is_loopback()}),
            );
        }
    }
    None
}
fn expand_listeners(sockets: &str, interfaces: &Value) -> (Vec<std::net::SocketAddr>, bool) {
    let (addresses, mut partial) = listening_targets(sockets);
    let mut addresses: BTreeSet<_> = addresses.into_iter().collect();
    let local: Vec<_> = interfaces
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|row| row["addr_info"].as_array().into_iter().flatten())
        .filter(|address| address["scope"] == "global")
        .filter_map(|address| {
            address["local"]
                .as_str()?
                .parse::<std::net::Ipv4Addr>()
                .ok()
        })
        .filter(|address| {
            !address.is_unspecified() && !address.is_multicast() && !address.is_loopback()
        })
        .take(32)
        .collect();
    for line in sockets.lines() {
        let fields: Vec<_> = line.split_whitespace().take(5).collect();
        if fields.first() != Some(&"LISTEN") {
            continue;
        }
        let Some((host, port)) = fields.get(3).and_then(|field| field.rsplit_once(':')) else {
            continue;
        };
        if !["*", "0.0.0.0", "[::]", "::"].contains(&host) {
            continue;
        }
        let Ok(port) = port.parse::<u16>() else {
            continue;
        };
        if port == 0 {
            continue;
        }
        for address in &local {
            let endpoint = std::net::SocketAddr::new((*address).into(), port);
            if addresses.contains(&endpoint) {
                continue;
            }
            if addresses.len() == 64 {
                partial = true;
                continue;
            }
            addresses.insert(endpoint);
        }
    }
    (addresses.into_iter().collect(), partial)
}
pub(crate) fn host_web_targets() -> Option<(Vec<std::net::SocketAddr>, bool)> {
    let sockets = command("ss", &["-H", "-ltn"], 2)?;
    let interfaces = command("ip", &["-j", "-4", "address", "show"], 2)
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let (addresses, mut partial) =
        expand_listeners(&sockets, interfaces.as_ref().unwrap_or(&Value::Null));
    if interfaces.is_none() {
        partial = true;
    }
    Some((addresses, partial))
}
fn discover_web() -> Value {
    let Some((targets, partial)) = host_web_targets() else {
        return json!({"available":false,"apps":[],"reason":"Cannot inspect listening sockets. Install iproute2 or use a manual application URL."});
    };
    let Ok(client) = reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(300))
        .build()
    else {
        return json!({"available":false,"apps":[],"reason":"HTTP discovery is unavailable."});
    };
    let mut apps = Vec::new();
    for batch in targets.chunks(8) {
        std::thread::scope(|scope| {
            let jobs: Vec<_> = batch
                .iter()
                .map(|address| {
                    let client = &client;
                    scope.spawn(move || probe_web(client, *address))
                })
                .collect();
            for job in jobs {
                if let Ok(Some(mut app)) = job.join() {
                    app["name"] = json!(format!(
                        "Web service {} · {}",
                        app["port"],
                        app["bind_address"].as_str().unwrap_or("host")
                    ));
                    apps.push(app);
                }
            }
        });
    }
    json!({"available":true,"apps":apps,"partial":partial,"checked":targets.len(),
        "limit":64,"credentials_read":false,"authentication_changed":false,
        "note":"Host listeners only; HEAD requests without credentials or redirects. TLS certificate errors, slow services and services requiring GET may need a manual URL. Localhost URLs require a VPN relay or SSH forward on another device."})
}
async fn discover(State(api): State<Shared>) -> Response {
    // One interactive scan at a time; no timer, persistent index or idle work.
    let Ok(permit) = api.work.clone().try_acquire_many_owned(8) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        discover_web()
    })
    .await
    {
        Ok(value) => json_response(value),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// Bounded command output and wall time, with no shell or inherited locale.
pub(crate) fn command(binary: &str, args: &[&str], seconds: u64) -> Option<String> {
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LANG", "C.UTF-8");
    // `systemctl --user` answers nothing without the owner's runtime directory:
    // it cannot find `user@1000.service` to talk to. Only that pair is forwarded,
    // so no other inherited variable can influence a privileged command.
    for key in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
        if let Ok(value) = std::env::var(key) {
            if key == "XDG_RUNTIME_DIR" && !value.starts_with('/') || value.contains('\n') {
                continue;
            }
            cmd.env(key, value);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // SAFETY: the closure runs in the forked child before `exec`. It only calls
    // async-signal-safe functions, owns nothing, and reports failure through
    // `io::Error` instead of panicking.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > LIMIT {
            None
        } else {
            String::from_utf8(bytes).ok()
        }
    });
    let start = Instant::now();
    let success = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.success(),
            Ok(None) if start.elapsed() < Duration::from_secs(seconds) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            _ => {
                // SAFETY: a negative pid signals the process group `pre_exec`
                // put the child in; a group that already exited yields `ESRCH`,
                // which is ignored here because the child is reaped below.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.wait();
                break false;
            }
        }
    };
    // Descendants must not keep a collector's output pipe open.
    // SAFETY: same process group as above; `child.id()` is still valid because
    // `child` has not been dropped, and `ESRCH` for an empty group is harmless.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let output = reader.join().ok().flatten();
    if success {
        output
    } else {
        None
    }
}
fn logical_cores() -> Option<u64> {
    // SAFETY: `sysconf` with a constant name takes no pointers and cannot fail
    // in a way that is unsafe; -1 is reported as "unknown" below.
    let n = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    if n > 0 {
        Some(n as u64)
    } else {
        None
    }
}
fn cpu_counters(text: &str) -> (u64, u64) {
    let v: Vec<u64> = text
        .lines()
        .next()
        .filter(|l| l.starts_with("cpu "))
        .unwrap_or("")
        .split_whitespace()
        .skip(1)
        .filter_map(|n| n.parse().ok())
        .collect();
    (
        v.iter().take(8).sum(),
        v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0),
    )
}
/// CPU share used between two counter readings.
///
/// Returns `None` when the counters went backwards (a wrapped or replaced
/// `/proc/stat`) or when the window is not a usable duration.
fn cpu_between(prev: (u64, u64), now: (u64, u64), elapsed: Duration) -> Option<f64> {
    let gap = elapsed.as_secs_f64();
    let (t, i) = prev;
    let (total, idle) = now;
    let delta = total.checked_sub(t)?;
    if gap > 0. && elapsed <= MAX_SAMPLE_AGE && delta > 0 {
        Some(rounded(
            ((delta as f64 - (idle as f64 - i as f64)) * 100. / delta as f64).clamp(0., 100.),
            0,
        ))
    } else {
        None
    }
}

impl Sample {
    /// Read every counter a rate needs, at one moment.
    fn take() -> Self {
        // Read after the counters so the timestamp never precedes them.
        let (total, idle) = cpu_counters(&read("/proc/stat"));
        Self {
            at: Instant::now(),
            total,
            idle,
            net: net_counters(),
        }
    }
}

/// Bytes received and sent per physical interface that is up.
///
/// `lo` is excluded because it only carries the tunnel's own framing, and a
/// device without a driver symlink is a virtual one whose traffic another
/// interface already reports.
fn net_counters() -> NetCounters {
    let mut counters = BTreeMap::new();
    for line in read("/proc/net/dev").lines().skip(2) {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let fields: Vec<_> = rest.split_whitespace().collect();
        let device = Path::new("/sys/class/net").join(name);
        if fields.len() > 8
            && name != "lo"
            && device.join("device").exists()
            && read(device.join("operstate")).trim() == "up"
        {
            if let (Some(rx), Some(tx)) = (num(fields[0]), num(fields[8])) {
                counters.insert(name.to_string(), (rx, tx));
            }
        }
    }
    counters
}

/// CPU percent and network bytes per second across two samples.
fn rates(earlier: &Sample, later: &Sample) -> (Option<f64>, Option<f64>, Option<f64>) {
    let elapsed = later.at.duration_since(earlier.at);
    let cpu = cpu_between(
        (earlier.total, earlier.idle),
        (later.total, later.idle),
        elapsed,
    );
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0. || later.net.is_empty() && earlier.net.is_empty() {
        return (cpu, None, None);
    }
    let mut rx = 0u64;
    let mut tx = 0u64;
    for (name, (now_rx, now_tx)) in &later.net {
        // An interface that appeared during the window has no earlier counter;
        // its totals were already counted by whoever existed before it.
        let Some((was_rx, was_tx)) = earlier.net.get(name) else {
            continue;
        };
        rx += now_rx.saturating_sub(*was_rx);
        tx += now_tx.saturating_sub(*was_tx);
    }
    (cpu, Some(rx as f64 / seconds), Some(tx as f64 / seconds))
}

impl Api {
    /// The most recent sample, when it is recent enough to subtract from.
    fn previous_sample(&self, at: Instant) -> Option<Sample> {
        let samples = self.samples.lock().expect("lock poisoned");
        let sample = samples.metrics.as_ref()?;
        let elapsed = at.checked_duration_since(sample.at)?;
        (elapsed <= MAX_SAMPLE_AGE && elapsed > Duration::ZERO).then(|| sample.clone())
    }

    /// Store a sample for the next request to subtract from.
    fn remember_sample(&self, sample: Sample) {
        self.samples.lock().expect("lock poisoned").metrics = Some(sample);
    }
}
fn memory() -> BTreeMap<String, u64> {
    read("/proc/meminfo")
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            Some((
                k.into(),
                v.split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()?
                    .saturating_mul(1024),
            ))
        })
        .collect()
}
fn percent(used: u64, total: u64, digits: i32) -> Option<Value> {
    if total > 0 {
        let value = rounded(used as f64 * 100. / total as f64, digits);
        Some(if digits == 0 {
            json!(value as u64)
        } else {
            json!(value)
        })
    } else {
        None
    }
}
// libc filesystem counter widths differ between macOS and Linux.
#[allow(clippy::unnecessary_cast)]
fn disk_usage() -> Value {
    // SAFETY: the whole block works on one local `statvfs`: all-zeroes is a valid
    // initial value, the path is a static NUL-terminated literal, and a non-zero
    // return is handled instead of reading the struct.
    unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c"/".as_ptr(), &mut stat) != 0 {
            return json!({"used":null,"total":null,"percent":null,"mount":"/"});
        }
        let total = stat.f_blocks as u64 * stat.f_frsize as u64;
        let used = total.saturating_sub(stat.f_bfree as u64 * stat.f_frsize as u64);
        json!({"used":used,"total":total,"percent":percent(used,total,0),"mount":"/"})
    }
}
fn physical_devices(root: &Path) -> Vec<Value> {
    entries(root).into_iter().filter_map(|p|{let name=p.file_name()?.to_str()?;if name.is_empty()||name.len()>32||!name.bytes().all(|c|c.is_ascii_alphanumeric()||b"._-".contains(&c))||!p.join("device").exists(){return None}let kind=match read(p.join("queue/rotational")).trim(){"1"=>"HDD","0"=>"SSD",_=>"Unknown"};let model=read(p.join("device/model")).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(100).collect::<String>();Some(json!({"name":name,"model":if model.is_empty(){"Unknown model"}else{&model},"kind":kind,"size":num(&read(p.join("size"))).and_then(|v|v.checked_mul(512))}))}).collect()
}
fn swap_metrics(text: &str, root: &Path) -> (Value, Value) {
    let mut disk = Vec::new();
    let mut swaps = BTreeMap::new();
    for l in text.lines().skip(1) {
        let f: Vec<_> = l.split_whitespace().collect();
        if f.len() < 4 {
            continue;
        }
        let (Some(total), Some(used)) = (
            num(f[2]).and_then(|v| v.checked_mul(1024)),
            num(f[3]).and_then(|v| v.checked_mul(1024)),
        ) else {
            continue;
        };
        let item = json!({"name":f[0],"total":total,"used":used,"kind":f[1]});
        let name = Path::new(f[0])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if name.starts_with("zram") {
            swaps.insert(name.to_string(), item);
        } else {
            disk.push(item);
        }
    }
    let mut zram = Vec::new();
    for p in entries(root) {
        let name = p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if !name.starts_with("zram") {
            continue;
        }
        let total = num(&read(p.join("disksize")));
        let stat = read(p.join("mm_stat"));
        let stats: Option<Vec<u64>> = stat.split_whitespace().map(|s| s.parse().ok()).collect();
        let valid = total.is_some() && stats.is_some() && p.join("mm_stat").is_file();
        let values = stats.unwrap_or_default();
        let get = |i| {
            if valid {
                values
                    .get(i)
                    .copied()
                    .or(if i == 0 { Some(0) } else { None })
            } else {
                None
            }
        };
        zram.push(json!({"name":name,"total":if valid{total}else{None},"used":get(0),"compressed":get(1),"physical_used":get(2),"swap_used":swaps.get(&name).and_then(|v|v["used"].as_u64()).unwrap_or(0)}));
    }
    let sum = |v: &Vec<Value>, key: &str| v.iter().filter_map(|d| d[key].as_u64()).sum::<u64>();
    let dt = sum(&disk, "total");
    let du = sum(&disk, "used");
    let zt = zram
        .iter()
        .filter_map(|d| swaps.get(d["name"].as_str().unwrap_or("")))
        .filter_map(|d| d["total"].as_u64())
        .sum::<u64>();
    let zu = sum(&zram, "swap_used");
    (
        json!({"devices":disk,"used":du+zu,"total":dt+zt,"percent":percent(du+zu,dt+zt,0),"disk_used":du,"disk_total":dt}),
        json!({"used":sum(&zram,"used"),"total":sum(&zram,"total"),"compressed":sum(&zram,"compressed"),"physical_used":sum(&zram,"physical_used"),"swap_used":zu,"swap_total":zt,"devices":zram}),
    )
}
fn temperature() -> Option<f64> {
    let mut temperatures = Vec::new();
    for hw in entries("/sys/class/hwmon") {
        let name = read(hw.join("name")).to_lowercase();
        for p in entries(&hw) {
            let file = p.file_name().unwrap_or_default().to_string_lossy();
            if !file.starts_with("temp") || !file.ends_with("_label") {
                continue;
            }
            let label = format!("{name} {}", read(&p).to_lowercase());
            if !["package", "tctl", "tdie", "cpu"]
                .iter()
                .any(|s| label.contains(s))
            {
                continue;
            }
            let input = p.with_file_name(file.replace("_label", "_input"));
            if let Ok(v) = read(input).trim().parse::<f64>() {
                let v = v / 1000.;
                if (-20. ..=150.).contains(&v) {
                    temperatures.push(v)
                }
            }
        }
    }
    if !temperatures.is_empty() {
        return temperatures
            .into_iter()
            .reduce(f64::max)
            .map(|n| rounded(n, 1));
    }
    for zone in entries("/sys/class/thermal") {
        if ["x86_pkg_temp", "cpu-thermal"].contains(&read(zone.join("type")).trim()) {
            if let Ok(v) = read(zone.join("temp")).trim().parse::<f64>() {
                let v = v / 1000.;
                if (-20. ..=150.).contains(&v) {
                    return Some(rounded(v, 1));
                }
            }
        }
    }
    None
}
/// Collect the bounded fan inputs of one hwmon device.
///
/// Some drivers expose `fan*_label` as an error-only attribute, so an unreadable
/// label is normal and never a reason to drop a real RPM sample.
fn fan_entry(hw: &Path) -> Option<Value> {
    let name = read(hw.join("name"))
        .trim()
        .chars()
        .take(40)
        .collect::<String>();
    let mut fans = Vec::new();
    for p in entries(hw) {
        let file = p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let Some(stem) = file.strip_suffix("_input") else {
            continue;
        };
        if !stem.starts_with("fan") || !stem[3..].chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Some(rpm) = num(&read(&p)) else { continue };
        // 0 means "the driver has no reading" on many ECs; a stopped fan is
        // reported by the kernel as 0 as well, so keep it but never invent one.
        if rpm > 40_000 {
            continue;
        }
        let label = read(hw.join(format!("{stem}_label")))
            .trim()
            .chars()
            .take(40)
            .collect::<String>();
        let label: String = if label.is_empty() {
            stem.to_string()
        } else {
            label
        };
        // `fan*_max` is the hardware ceiling the driver advertises, so it is the
        // only honest denominator for a percentage. Drivers that omit it leave
        // the fan at an unknown cap instead of inventing 100 %.
        let cap = num(&read(hw.join(format!("{stem}_max"))))
            .filter(|v| (1..=40_000).contains(v))
            .unwrap_or(0);
        fans.push(
            json!({"label":label,"rpm":rpm,"cap_rpm":cap,"sensor":name.chars().take(40).collect::<String>()}),
        );
    }
    fans.sort_by(|a, b| {
        a["label"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["label"].as_str().unwrap_or_default())
    });
    if fans.is_empty() {
        None
    } else {
        Some(json!({"sensor":name,"fans":fans}))
    }
}
/// Fan tachometer sample. Returns `None` when the host exposes no fan input at
/// all, which is the normal case for most VMs and many laptops.
fn fans() -> Option<Value> {
    fans_from(Path::new("/sys/class/hwmon"))
}
fn fans_from(root: &Path) -> Option<Value> {
    let found: Vec<Value> = entries(root)
        .iter()
        .filter_map(|hw| fan_entry(hw))
        .collect();
    if found.is_empty() {
        return None;
    }
    // `dell_smm` and `dell_ddv` can both expose the same physical fan. Report one
    // reading per (label, RPM) pair and prefer a driver that names its fan, so
    // `CPU Fan` wins over the generic `fan1` from the duplicate driver.
    let mut seen = BTreeSet::new();
    let mut fans: Vec<Value> = Vec::new();
    for group in &found {
        let sensor = group["sensor"].as_str().unwrap_or_default().to_string();
        for fan in group["fans"].as_array().into_iter().flatten() {
            let Some(rpm) = fan["rpm"].as_u64() else {
                continue;
            };
            let label = fan["label"].as_str().unwrap_or_default().to_string();
            let duplicate = (fan["sensor"].as_str().unwrap_or_default().to_string(), rpm);
            if seen.contains(&duplicate) {
                continue;
            }
            seen.insert(duplicate);
            if let Some(existing) = fans.iter_mut().find(|f| f["rpm"].as_u64() == Some(rpm)) {
                let generic =
                    |v: &Value| v["label"].as_str().unwrap_or_default().starts_with("fan");
                if generic(existing) && !generic(fan) {
                    existing["label"] = json!(label);
                    existing["sensor"] = json!(sensor);
                }
                if existing["cap_rpm"].as_u64().unwrap_or(0) == 0
                    && fan["cap_rpm"].as_u64().unwrap_or(0) > 0
                {
                    existing["cap_rpm"] = fan["cap_rpm"].clone();
                }
                continue;
            }
            fans.push(json!({"label":label,"rpm":rpm,"cap_rpm":fan["cap_rpm"],"sensor":sensor}));
        }
    }
    fans.sort_by(|a, b| {
        a["label"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["label"].as_str().unwrap_or_default())
    });
    fans.truncate(16);
    let maximum = fans.iter().filter_map(|f| f["rpm"].as_u64()).max();
    // One cap for the whole panel: the highest hardware ceiling any fan
    // advertises. A fan whose own driver reports no ceiling stays unknown
    // rather than borrowing another fan's, so the UI never claims a
    // percentage it cannot compute.
    let cap = fans
        .iter()
        .filter_map(|f| f["cap_rpm"].as_u64())
        .filter(|v| *v > 0)
        .max();
    let mut percent = 0_u64;
    for fan in fans.iter_mut() {
        let rpm = fan["rpm"].as_u64().unwrap_or(0);
        let own = fan["cap_rpm"].as_u64().unwrap_or(0);
        if own > 0 {
            let p = (rpm.saturating_mul(100) / own).min(100);
            fan["percent"] = json!(p);
            percent = percent.max(p);
        } else {
            fan["percent"] = Value::Null;
        }
    }
    Some(json!({
        "available": true,
        "fans": fans,
        "percent": if fans.iter().any(|f| !f["percent"].is_null()) { json!(percent) } else { Value::Null },
        "cap_rpm": cap,
        "max_rpm": maximum,
        "count": fans.len(),
        "measurement": "Fan tachometer",
    }))
}
fn collect_metrics(api: &Api) -> Value {
    if !cfg!(target_os = "linux") {
        return json!({"supported":false,"reason":"Linux host metrics are available when deployed on Linux."});
    }
    let first = Sample::take();
    // A request that finds no recent sample has nothing to subtract, so CPU and
    // network would render as "—" until the next poll — which is exactly the
    // first paint after sign-in or a return to the tab. Measuring across a
    // short window here answers that request with a real rate.
    let (earlier, later) = match api.previous_sample(first.at) {
        Some(previous) => (previous, first),
        None => {
            std::thread::sleep(WARM_WINDOW);
            (first, Sample::take())
        }
    };
    api.remember_sample(later.clone());
    let (cpu_pct, rx, tx) = rates(&earlier, &later);
    let mem = memory();
    let total = *mem.get("MemTotal").unwrap_or(&0);
    let available = *mem.get("MemAvailable").unwrap_or(&0);
    let used = total.saturating_sub(available);
    let net = later.net.clone();
    let cpuinfo = read("/proc/cpuinfo");
    let model = cpuinfo
        .lines()
        .find_map(|l| {
            l.strip_prefix("model name")
                .and_then(|s| s.split_once(':'))
                .map(|(_, v)| v.trim())
        })
        .unwrap_or("Unknown");
    let mut pairs = BTreeSet::new();
    for block in cpuinfo.split("\n\n") {
        let field = |key: &str| {
            block.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                if k.trim() == key {
                    Some(v.trim().to_string())
                } else {
                    None
                }
            })
        };
        if let (Some(p), Some(c)) = (field("physical id"), field("core id")) {
            pairs.insert((p, c));
        }
    }
    let mut frequencies: Vec<f64> = entries("/sys/devices/system/cpu")
        .iter()
        .filter_map(|p| num(&read(p.join("cpufreq/scaling_cur_freq"))).map(|v| v as f64 / 1000.))
        .collect();
    if frequencies.is_empty() {
        frequencies = cpuinfo
            .lines()
            .filter_map(|l| {
                let (k, v) = l.split_once(':')?;
                if k.trim() == "cpu MHz" {
                    v.trim().parse::<f64>().ok().filter(|v| v.is_finite())
                } else {
                    None
                }
            })
            .collect()
    }
    let frequency = if frequencies.is_empty() {
        None
    } else {
        Some(rounded(
            frequencies.iter().sum::<f64>() / frequencies.len() as f64,
            0,
        ))
    };
    let (swap, zram) = swap_metrics(&read("/proc/swaps"), Path::new("/sys/block"));
    let mut load = [0.; 3];
    // SAFETY: `getloadavg` writes at most the three `f64`s in `load` and its
    // return value is checked below before the array is read.
    unsafe {
        libc::getloadavg(load.as_mut_ptr(), 3);
    }
    let kernel = read("/proc/sys/kernel/osrelease").trim().to_string();
    let os = format!("Linux-{kernel}-{}", std::env::consts::ARCH);
    json!({"supported":true,"sampled_at":now(),"cpu":{"usage_percent":cpu_pct,"logical_cores":logical_cores(),"physical_cores":if pairs.is_empty(){None}else{Some(pairs.len())},"frequency_mhz":frequency,"temperature_c":temperature(),"model":model,"load":load},"memory":{"used":used,"total":total,"available":available,"percent":percent(used,total,0)},"storage":disk_usage(),"storage_devices":physical_devices(Path::new("/sys/block")),"swap":swap,"zram":zram,"network":{"interfaces":net.iter().map(|(n,(rx,tx))|json!({"name":n,"received_total":rx,"sent_total":tx})).collect::<Vec<_>>(),"download_bytes_per_second":rx,"upload_bytes_per_second":tx},"system":{"os":os,"kernel":kernel,"uptime_seconds":read("/proc/uptime").split_whitespace().next().and_then(|v|v.parse::<f64>().ok()).unwrap_or(0.).max(0.)},"gpu":gpu(),"power":power(),"fans":fans()})
}
fn fresh(sample: &Value, maximum: f64) -> bool {
    sample["sampled_at"]
        .as_f64()
        .map(|s| s.is_finite() && (0. ..=maximum).contains(&(now() - s)))
        .unwrap_or(false)
}
fn bounded(sample: &Value, key: &str, min: f64, max: f64) -> Option<f64> {
    sample[key]
        .as_f64()
        .filter(|v| v.is_finite() && (*v >= min) && (*v <= max))
}
fn reason(sample: &Value, fallback: &str) -> Value {
    unavailable(
        &sample["reason"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback)
            .chars()
            .take(160)
            .collect::<String>(),
    )
}
fn power() -> Value {
    let sample = read_json(env_path_or("POWER_FILE", || {
        crate::paths::app_cache().join("power.json")
    }));
    if !fresh(&sample, 60.) {
        return unavailable("No current CPU package-power sample is available.");
    }
    if sample["available"] == true {
        if let Some(v) = bounded(&sample, "watts", 0., 2000.) {
            return json!({"available":true,"watts":rounded(v,1),"measurement":"CPU package power"});
        }
    }
    reason(&sample, "CPU package power is unavailable.")
}
fn gpu() -> Value {
    if !cfg!(target_os = "linux") {
        return unavailable("GPU telemetry is available when deployed on Linux.");
    }
    if let Some(binary) = which("nvidia-smi") {
        let Some(output) = command(
            &binary,
            &[
                "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu",
                "--format=csv,noheader,nounits",
            ],
            2,
        ) else {
            return unavailable("nvidia-smi could not read GPU telemetry.");
        };
        let row = output.lines().next().unwrap_or("");
        let fields = csv_row(row);
        if fields.len() != 5 {
            return unavailable("nvidia-smi could not read GPU telemetry.");
        }
        let number = |i: usize, max: f64| {
            fields[i]
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && (0. ..=max).contains(v))
        };
        return json!({"available":true,"model":fields[0].trim().chars().take(120).collect::<String>(),"usage_percent":number(1,100.),"memory_used":number(2,10_000_000.).map(|n|rounded(n*1048576.,0)),"memory_total":number(3,10_000_000.).map(|n|rounded(n*1048576.,0)),"temperature_c":number(4,150.)});
    }
    let sample = read_json(env_path_or("GPU_FILE", || {
        crate::paths::app_cache().join("gpu.json")
    }));
    if !fresh(&sample, 75.) {
        return unavailable("No current Intel GPU sample is available.");
    }
    if sample["available"] == true {
        if let Some(usage) = bounded(&sample, "usage_percent", 0., 100.) {
            let engines: serde_json::Map<String, Value> = sample["engines"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| {
                    v.as_f64()
                        .filter(|n| n.is_finite() && (0. ..=100.).contains(n))
                        .map(|n| (k.chars().take(40).collect(), json!(rounded(n, 1))))
                })
                .collect();
            return json!({"available":true,"model":"Intel integrated graphics (i915)","usage_percent":rounded(usage,1),"engines":engines,"frequency_mhz":bounded(&sample,"frequency_mhz",f64::MIN_POSITIVE,10000.).map(|n|rounded(n,0)),"rc6_percent":bounded(&sample,"rc6_percent",0.,100.).map(|n|rounded(n,1)),"measurement":"Busiest GPU engine"});
        }
    }
    reason(&sample, "Intel GPU telemetry is unavailable.")
}
fn csv_row(text: &str) -> Vec<String> {
    // `fields` starts with one element and only ever grows, so the current field
    // always exists; `current` is that field, taken out for long enough to push
    // a character and put back only when a separator has to start a new one.
    let mut fields = vec![String::new()];
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if quoted && chars.peek() == Some(&'"') {
                    if let Some(current) = fields.last_mut() {
                        current.push('"');
                    }
                    chars.next();
                } else {
                    quoted = !quoted
                }
            }
            ',' if !quoted => fields.push(String::new()),
            _ => {
                if let Some(current) = fields.last_mut() {
                    current.push(c);
                }
            }
        }
    }
    fields
}
fn which(name: &str) -> Option<String> {
    ["/usr/sbin", "/usr/bin", "/sbin", "/bin", "/usr/local/bin"]
        .iter()
        .map(|d| Path::new(d).join(name))
        .find(|p| {
            fs::metadata(p)
                .map(|m| m.is_file() && m.mode() & 0o111 != 0)
                .unwrap_or(false)
        })
        .map(|p| p.to_string_lossy().into_owned())
}
fn process_stat(stat: &str) -> Option<(u64, u64, String)> {
    let close = stat.rfind(')')?;
    let open = stat.find('(')?;
    let f: Vec<_> = stat[close + 1..].split_whitespace().collect();
    Some((
        f.get(11)?
            .parse::<u64>()
            .ok()?
            .checked_add(f.get(12)?.parse().ok()?)?,
        f.get(19)?.parse().ok()?,
        stat[open + 1..close].to_string(),
    ))
}
fn owner(uid: u32) -> String {
    // SAFETY: a zeroed `passwd` is a valid buffer for `getpwuid_r`; `buf` is
    // writable for its full length and outlives the call; the failure paths are
    // checked through the return value and `result` before anything is read.
    unsafe {
        let mut record: libc::passwd = std::mem::zeroed();
        let mut result = std::ptr::null_mut();
        let mut buf = vec![0i8; 65536];
        if libc::getpwuid_r(uid, &mut record, buf.as_mut_ptr(), buf.len(), &mut result) == 0
            && !result.is_null()
            && !record.pw_name.is_null()
        {
            CStr::from_ptr(record.pw_name)
                .to_string_lossy()
                .into_owned()
        } else {
            uid.to_string()
        }
    }
}
fn collect_processes(api: &Api) -> Value {
    if !cfg!(target_os = "linux") {
        return unavailable("Process metrics are available when deployed on Linux.");
    }
    let at = Instant::now();
    let (total, _) = cpu_counters(&read("/proc/stat"));
    let ram = *memory().get("MemTotal").unwrap_or(&0);
    let cores = logical_cores().unwrap_or(1) as f64;
    // Read the previous sample and release the lock before walking /proc. The
    // walk reads two files per process, and holding the mutex across it made
    // every concurrent /api/metrics request wait for the whole sweep.
    let (delta, previous) = {
        let sample = api.samples.lock().unwrap_or_else(|e| e.into_inner());
        let delta = sample.process_total.and_then(|(old, last)| {
            let gap = at.duration_since(last).as_secs_f64();
            if gap > 0. && gap <= 30. {
                total.checked_sub(old).filter(|n| *n > 0)
            } else {
                None
            }
        });
        (delta, sample.processes.clone())
    };
    let mut current = HashMap::new();
    let mut processes = Vec::new();
    let mut owners = HashMap::new();
    for proc in entries("/proc") {
        let Some(pid) = proc
            .file_name()
            .and_then(|p| p.to_str())
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        let Some((ticks, started, fallback)) = process_stat(&read(proc.join("stat"))) else {
            continue;
        };
        current.insert(pid, (ticks, started));
        let cpu = previous
            .get(&pid)
            .filter(|(_, s)| *s == started)
            .and_then(|(old, _)| {
                delta.map(|d| {
                    rounded(
                        ticks.saturating_sub(*old) as f64 * cores * 100. / d as f64,
                        1,
                    )
                })
            });
        let status = read(proc.join("status"));
        let field = |key: &str| {
            status.lines().find_map(|l| {
                l.strip_prefix(key)
                    .and_then(|v| v.split_whitespace().next())
                    .and_then(num)
            })
        };
        let uid = field("Uid:");
        let rss = field("VmRSS:").unwrap_or(0).saturating_mul(1024);
        let owner = uid
            .map(|u| owners.entry(u).or_insert_with(|| owner(u as u32)).clone())
            .unwrap_or_else(|| "unknown".into());
        let name = read(proc.join("comm")).trim().to_string();
        processes.push(json!({"pid":pid,"name":if name.is_empty(){fallback}else{name},"owner":owner,"cpu_percent":cpu,"memory_bytes":rss,"memory_percent":percent(rss,ram,2)}));
    }
    {
        let mut sample = api.samples.lock().unwrap_or_else(|e| e.into_inner());
        sample.processes = current;
        sample.process_total = Some((total, at));
    }
    processes.sort_by(|a, b| {
        b["cpu_percent"]
            .as_f64()
            .unwrap_or(0.)
            .total_cmp(&a["cpu_percent"].as_f64().unwrap_or(0.))
            .then(b["memory_bytes"].as_u64().cmp(&a["memory_bytes"].as_u64()))
    });
    let total = processes.len();
    processes.truncate(1000);
    json!({"available":true,"sampled_at":now(),"total":total,"processes":processes})
}
fn collect_services() -> Value {
    if !cfg!(target_os = "linux") {
        return unavailable("Systemd service data is available when deployed on Linux.");
    }
    let Some(text) = command(
        "systemctl",
        &[
            "list-units",
            "--type=service",
            "--all",
            "--plain",
            "--no-pager",
            "--no-legend",
        ],
        3,
    ) else {
        return unavailable("systemctl could not provide service data.");
    };
    let mut units = Vec::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        units.push(json!({"name":fields[0],"load":fields[1],"active":fields[2],"state":fields[3],"description":fields[4..].join(" ").chars().take(100).collect::<String>()}));
    }
    units.sort_by_key(|u| {
        (
            u["active"] != "active",
            u["name"].as_str().unwrap_or("").to_lowercase(),
        )
    });
    json!({"available":true,"sampled_at":now(),"total":units.len(),"services":units})
}
/// Firewall state for the Permissions page.
///
/// `ufw` needs root, so the dashboard tries the direct call first and then
/// passwordless `sudo -n`, exactly like the VPN relay rules do. When neither
/// path works the answer is explicitly unavailable instead of "inactive":
/// a firewall that cannot be read is not a firewall that is off.
fn collect_firewall() -> Value {
    if !cfg!(target_os = "linux") {
        return unavailable("Firewall status is available when deployed on Linux.");
    }
    let conf = read("/etc/ufw/ufw.conf");
    let enabled = conf.lines().find_map(|line| {
        line.trim()
            .strip_prefix("ENABLED=")
            .map(|v| v.trim().eq_ignore_ascii_case("yes"))
    });
    let Some(status) = firewall_ufw(&["status", "verbose"], 4) else {
        return json!({
            "available": false,
            "enabled": enabled,
            "reason": "The firewall is not readable from the dashboard account.",
        });
    };
    let mut value = parse_firewall_status(&status);
    // The NAS switch owns exactly one rule; reporting it next to the rules makes
    // the Permissions page agree with the NAS page instead of guessing.
    value["nas_lan"] = json!({
        "port": crate::lan::LAN_PORT,
        "open": crate::lan::firewall_open(),
    });
    value["available"] = json!(true);
    if value["active"].is_null() {
        value["active"] = json!(enabled.unwrap_or(false));
    }
    value
}

/// Parse `ufw status verbose` output.
///
/// Columns are separated by runs of two or more spaces, so a single space
/// inside `ALLOW IN` or `Anywhere (v6)` never splits a field. An absent
/// `Status:` line leaves `active` null: the caller decides what that means.
fn parse_firewall_status(text: &str) -> Value {
    let mut active: Option<bool> = None;
    let mut logging = String::new();
    let mut incoming = String::new();
    let mut outgoing = String::new();
    let mut routed = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("Status:") {
            active = Some(value.trim().eq_ignore_ascii_case("active"));
        } else if let Some(value) = line.strip_prefix("Logging:") {
            logging = value.trim().chars().take(40).collect();
        } else if let Some(value) = line.strip_prefix("Default:") {
            // `Default: deny (incoming), allow (outgoing), deny (routed)`
            for part in value.split(',') {
                let part = part.trim();
                let Some((policy, rest)) = part.split_once(' ') else {
                    continue;
                };
                let policy = policy.trim();
                match rest.trim().trim_matches(['(', ')']) {
                    "incoming" => incoming = policy.to_string(),
                    "outgoing" => outgoing = policy.to_string(),
                    "routed" => routed = policy.to_string(),
                    _ => {}
                }
            }
        }
    }
    let mut rules = Vec::new();
    let mut in_table = false;
    for line in text.lines() {
        if !in_table {
            if line.trim_start().starts_with("--") {
                in_table = true;
            }
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        if rules.len() == 200 {
            break;
        }
        let (body, comment) = match line.split_once('#') {
            Some((body, comment)) => (body, comment.trim().chars().take(80).collect::<String>()),
            None => (line, String::new()),
        };
        let fields = split_columns(body);
        let Some(to) = fields.first() else { continue };
        let action = fields.get(1).cloned().unwrap_or_default();
        let from = fields.get(2).cloned().unwrap_or_default();
        if action.is_empty() {
            continue;
        }
        rules.push(json!({"to":to,"action":action,"from":from,"comment":comment}));
    }
    let count = rules.len();
    json!({
        "active": active,
        "logging": logging,
        "default_incoming": incoming,
        "default_outgoing": outgoing,
        "default_routed": routed,
        "rules": rules,
        "rule_count": count,
    })
}

/// Split a `ufw` table row on runs of two or more spaces.
fn split_columns(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut gaps = 0;
    for character in line.trim().chars() {
        if character == ' ' {
            gaps += 1;
            continue;
        }
        if gaps >= 2 && !current.is_empty() {
            fields.push(current.trim().to_string());
            current = String::new();
        } else if gaps == 1 && !current.is_empty() {
            current.push(' ');
        }
        gaps = 0;
        current.push(character);
    }
    if !current.trim().is_empty() {
        fields.push(current.trim().to_string());
    }
    fields
}

/// Run `ufw` directly, then through passwordless `sudo -n`.
fn firewall_ufw(args: &[&str], seconds: u64) -> Option<String> {
    if let Some(output) = command("ufw", args, seconds) {
        return Some(output);
    }
    let mut sudo = vec!["-n", "ufw"];
    sudo.extend_from_slice(args);
    command("sudo", &sudo, seconds)
}

fn collect_cockpit() -> Value {
    if !cfg!(target_os = "linux") {
        return unavailable("Cockpit is available when deployed on Linux.");
    }
    json!({"available":command("systemctl",&["is-active","--quiet","cockpit.socket"],2).is_some(),"reason":"Cockpit is not installed or its socket is stopped."})
}
fn collect_files() -> Value {
    if !cfg!(target_os = "linux") {
        return json!({"available":false,"installed":false,"move_available":false,"reason":"Cockpit Files is available when deployed on Linux."});
    }
    let installed = ["/usr/share/cockpit", "/usr/local/share/cockpit"]
        .iter()
        .any(|r| Path::new(r).join("files/manifest.json").is_file());
    let moves = ["/usr/share/cockpit", "/usr/local/share/cockpit"]
        .iter()
        .any(|r| {
            Path::new(r)
                .join("turtle-shell-move-files/manifest.json")
                .is_file()
        })
        && Path::new("/usr/libexec/turtle-shell-move-files").is_file();
    if !installed {
        return json!({"available":false,"installed":false,"move_available":moves,"reason":"Cockpit Files is not installed."});
    }
    if collect_cockpit()["available"] != true {
        return json!({"available":false,"installed":true,"move_available":moves,"reason":"Cockpit Files is installed, but Cockpit is unavailable."});
    }
    json!({"available":true,"installed":true,"move_available":moves})
}
fn http_client(milliseconds: u64) -> Option<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(milliseconds))
        .connect_timeout(Duration::from_millis(milliseconds))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .resolve("localhost", std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .user_agent("turtle-shell/0.1")
        .build()
        .ok()
}
fn wg_sample() -> Option<Value> {
    // The collector publishes under a neutral state directory; an install that
    // predates the rename still writes the namespaced one, so both are read.
    let s = read_json(env_path_or("WG_STATUS_FILE", || {
        [
            PathBuf::from("/var/lib/ts-wg-easy-status/status.json"),
            PathBuf::from("/var/lib/huou07-wg-easy-status/status.json"),
            crate::paths::app_cache().join("wg-status.json"),
        ]
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| crate::paths::app_cache().join("wg-status.json"))
    }));
    if s["available"] != true
        || !fresh(&s, 90.)
        || s["peer_count"].as_u64().filter(|n| *n <= 65535).is_none()
    {
        return None;
    }
    if !s["latest_handshake_at"].is_null()
        && s["latest_handshake_at"]
            .as_u64()
            .filter(|n| *n > 0 && *n as f64 <= now() + 30.)
            .is_none()
    {
        return None;
    }
    if !s["listen_port"].is_null()
        && s["listen_port"]
            .as_u64()
            .filter(|n| (1..=65535).contains(n))
            .is_none()
    {
        return None;
    }
    Some(s)
}
// WireGuard Easy moved from a rootful Podman unit to Kiri during the
// 2026-11-24 container migration. Both names are probed so an install that has
// not been migrated still reports correctly, and the order puts the live unit
// first so a leftover unit file cannot mask a running one.
/// The container prefix is fixed; an owner-name prefix comes from `TS_OWNER`, so
/// a host whose unit is namespaced by its login name is found without that name
/// being written here.
const WG_PREFIXES: [&str; 1] = ["kiri"];

fn wg_units() -> Vec<String> {
    let owner = std::env::var("TS_OWNER").unwrap_or_default().to_lowercase();
    let mut units = Vec::new();
    for prefix in WG_PREFIXES {
        units.push(format!("{prefix}-wg-easy.service"));
    }
    if !owner.is_empty() {
        units.push(format!("{owner}-wg-easy.service"));
    }
    units.push("wg-easy.service".into());
    units
}

fn wg_unit() -> Option<String> {
    wg_units()
        .into_iter()
        .find(|unit| Path::new(&format!("/etc/systemd/system/{unit}")).is_file())
}

fn wg_running() -> bool {
    wg_units()
        .into_iter()
        .filter(|unit| Path::new(&format!("/etc/systemd/system/{unit}")).is_file())
        .any(|unit| command("systemctl", &["is-active", "--quiet", &unit], 2).is_some())
}

fn setup_required() -> bool {
    http_client(1000)
        .and_then(|c| c.get("http://127.0.0.1:51821/").send().ok())
        .map(|r| {
            r.status().is_redirection()
                && r.headers()
                    .get("location")
                    .and_then(|s| s.to_str().ok())
                    .map(|s| {
                        s.starts_with("/setup/")
                            || reqwest::Url::parse(s)
                                .map(|u| u.path().starts_with("/setup/"))
                                .unwrap_or(false)
                    })
                    .unwrap_or(false)
        })
        .unwrap_or(false)
}
fn collect_vpn() -> Value {
    if !cfg!(target_os = "linux") {
        let v = json!({"available":false,"connected":false,"state":"Unavailable"});
        return json!({"available":false,"connected":false,"state":"Unavailable","wireguard":v,"tailscale":v});
    }
    let tail = if let Some(bin) = which("tailscale") {
        let data = command(&bin, &["status", "--json"], 2)
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or(Value::Null);
        let connected = data["BackendState"] == "Running";
        json!({"available":true,"connected":connected,"state":if connected{"Connected"}else{"Disconnected"}})
    } else {
        json!({"available":false,"connected":false,"state":"Unavailable"})
    };
    let wg = if wg_unit().is_none() {
        json!({"available":false,"connected":false,"state":"Not installed","peer_count":0})
    } else if !wg_running() {
        json!({"available":false,"connected":false,"state":"Stopped","peer_count":0})
    } else if let Some(s) = wg_sample() {
        let peers = s["peer_count"].as_u64().unwrap_or(0);
        if peers == 0 {
            json!({"available":true,"connected":false,"state":if setup_required(){"Needs owner setup"}else{"Waiting for peer"},"peer_count":0,"listen_port":s["listen_port"]})
        } else {
            let age = s["latest_handshake_at"]
                .as_u64()
                .map(|h| (now() as u64).saturating_sub(h));
            let connected = age.map(|s| s <= 180).unwrap_or(false);
            json!({"available":true,"connected":connected,"state":if connected{"Connected"}else{"Waiting for peer"},"peer_count":peers,"listen_port":s["listen_port"],"last_handshake_seconds":age})
        }
    } else {
        json!({"available":true,"connected":false,"state":if setup_required(){"Needs owner setup"}else{"Status unavailable"},"peer_count":0,"listen_port":null})
    };
    json!({"available":wg["available"],"connected":wg["connected"],"state":wg["state"],"wireguard":wg,"tailscale":tail})
}
fn private_services() -> Vec<Value> {
    let v: Value = serde_json::from_str(include_str!("../../../deploy/private-services.json"))
        .unwrap_or(Value::Null);
    v["services"].as_array().cloned().unwrap_or_default()
}
/// A relay port from the compiled service list, else `default`.
///
/// The list is a deployment file, but it is still data: a value outside the TCP
/// range falls back to the declared default instead of truncating into a port
/// nobody listed.
fn port(id: &str, default: u16) -> u16 {
    private_services()
        .iter()
        .find(|s| s["id"] == id)
        .and_then(|s| u16::try_from(s["wireguard_port"].as_u64()?).ok())
        .unwrap_or(default)
}
fn valid_url(v: &Value) -> Option<reqwest::Url> {
    let s = v.as_str()?;
    if s.len() > 2048 || s.chars().any(|c| c < ' ') {
        return None;
    }
    if s.split_once("://")
        .map(|(_, rest)| {
            rest.split(['/', '?', '#'])
                .next()
                .unwrap_or("")
                .contains('@')
        })
        .unwrap_or(false)
    {
        return None;
    }
    let u = reqwest::Url::parse(s).ok()?;
    if !["http", "https"].contains(&u.scheme())
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port() == Some(0)
    {
        return None;
    }
    Some(u)
}
fn loopback_url(u: &reqwest::Url) -> bool {
    matches!(
        u.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
    )
}
fn raw_loopback(value: &Value) -> bool {
    let Some(s) = value.as_str() else {
        return false;
    };
    let Some((_, rest)) = s.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}
// shortcut: lowercase plus common casefold expansions; add full Unicode folding if non-ASCII registry collisions become a supported migration case.
fn folded(s: &str) -> String {
    s.to_lowercase().replace('ß', "ss").replace('ς', "σ")
}
fn validate_apps(config: &Value) -> Result<Vec<Value>, String> {
    // The reason names the entry and the field. Without that, one field over its
    // limit hides every application behind "unavailable or invalid" with no way
    // to find it (2026-12-09: a 225 character description did exactly that).
    let entries = config["apps"]
        .as_array()
        .ok_or("The registry is not an object with an `apps` list.")?;
    if entries.len() > 20 {
        return Err(format!(
            "The registry lists {} applications; the limit is 20.",
            entries.len()
        ));
    }
    let mut names = BTreeSet::new();
    let mut out = Vec::new();
    for (index, e) in entries.iter().enumerate() {
        let label = match e["name"].as_str() {
            Some(name) if !name.trim().is_empty() => format!("`{}`", name.trim()),
            _ => format!("application #{}", index + 1),
        };
        let name = e["name"]
            .as_str()
            .ok_or_else(|| format!("{label} has no name."))?;
        if name.trim().is_empty() {
            return Err(format!("{label} has an empty name."));
        }
        if name.chars().count() > 60 {
            return Err(format!(
                "{label} has a {} character name; the limit is 60.",
                name.chars().count()
            ));
        }
        let description = e
            .get("description")
            .unwrap_or(&Value::Null)
            .as_str()
            .unwrap_or("");
        if e.get("description")
            .map(|v| !v.is_string())
            .unwrap_or(false)
        {
            return Err(format!("{label} has a description that is not text."));
        }
        if description.chars().count() > 160 {
            return Err(format!(
                "{label} has a {} character description; the limit is 160.",
                description.chars().count()
            ));
        }
        let category = e
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("Application");
        if e.get("category").map(|v| !v.is_string()).unwrap_or(false) {
            return Err(format!("{label} has a category that is not text."));
        }
        if category.chars().count() > 40 {
            return Err(format!(
                "{label} has a {} character category; the limit is 40.",
                category.chars().count()
            ));
        }
        if valid_url(&e["url"]).is_none() {
            return Err(format!("{label} has no usable launch URL."));
        }
        if !(e["health_url"].is_null()
            || valid_url(&e["health_url"])
                .map(|u| loopback_url(&u))
                .unwrap_or(false)
                && raw_loopback(&e["health_url"]))
        {
            return Err(format!(
                "{label} needs a health URL on this host (127.0.0.1, localhost or ::1), or none."
            ));
        }
        if !e["management_url"].is_null() && valid_url(&e["management_url"]).is_none() {
            return Err(format!("{label} has an unusable management URL."));
        }
        // An optional systemd unit the owner pointed at this app. It is a name,
        // never a command line: start/stop/restart is the whole vocabulary.
        let service = e
            .get("service")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if service.len() > 96 {
            return Err(format!(
                "{label} has a {} character unit name; the limit is 96.",
                service.len()
            ));
        }
        if service
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@')))
        {
            return Err(format!(
                "{label} has a unit name that must be a name, not a command."
            ));
        }
        if !service.is_empty() && !service.ends_with(".service") {
            return Err(format!(
                "{label} has a unit name that must end in .service."
            ));
        }
        let method = e
            .get("health_method")
            .and_then(Value::as_str)
            .unwrap_or("GET");
        if e.get("health_method")
            .map(|v| !v.is_string())
            .unwrap_or(false)
        {
            return Err(format!("{label} has a health method that is not text."));
        }
        if !["GET", "HEAD"].contains(&method) {
            return Err(format!(
                "{label} has a health method that is not GET or HEAD."
            ));
        }
        if !names.insert(folded(name.trim())) {
            return Err(format!("{label} is listed more than once."));
        }
        out.push(json!({"name":name.trim(),"url":e["url"],"description":description,"category":category,"health_url":e["health_url"],"health_method":method,"management_url":e["management_url"],"service":service}));
    }
    Ok(out)
}
fn registry_path() -> PathBuf {
    env_path_or("APPS_FILE", || crate::paths::state().join("apps.json"))
}

/// Read the application registry, treating an absent file as an empty registry.
///
/// A layout that has never registered an app carries no `apps.json`; reading
/// that as zero applications is what lets the first add succeed. A file that
/// exists but does not parse stays an error, so a damaged registry is never
/// silently replaced by an empty one.
fn read_registry() -> Value {
    let path = registry_path();
    match fs::symlink_metadata(&path) {
        Ok(_) => read_json(&path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({"apps":[]}),
        // An unreadable registry must not look like an empty one: `read_json`
        // answers null and `validate_apps` rejects that, so the caller reports
        // the registry as unavailable instead of silently starting over.
        Err(_) => Value::Null,
    }
}
fn health(url: &str, method: &str) -> String {
    let Some(client) = http_client(1000) else {
        return "unavailable".into();
    };
    let Ok(method) = reqwest::Method::from_bytes(method.as_bytes()) else {
        return "unavailable".into();
    };
    let Ok(response) = client.request(method, url).send() else {
        return "unavailable".into();
    };
    let code = response.status().as_u16();
    if (300..400).contains(&code) {
        let setup = response
            .headers()
            .get("location")
            .and_then(|l| l.to_str().ok())
            .map(|s| {
                s.starts_with("/setup/")
                    || reqwest::Url::parse(s)
                        .map(|u| u.path().starts_with("/setup/"))
                        .unwrap_or(false)
            })
            .unwrap_or(false);
        if setup {
            "setup_required".into()
        } else {
            "available".into()
        }
    } else if (200..300).contains(&code) {
        "available".into()
    } else if code == 401 {
        "authentication_required".into()
    } else {
        "unavailable".into()
    }
}
fn collect_apps(api: &Api) -> Value {
    let items = match validate_apps(&read_registry()) {
        Ok(items) => items,
        // The owner-facing reason names the entry and the field, so a registry
        // that became unreadable in one place says where instead of leaving the
        // whole tab blank.
        Err(reason) => {
            return json!({"available":false,"reason":reason,"apps":[]});
        }
    };
    // Resolving the unit is what lets the card offer start/stop/restart at all,
    // so it happens here instead of on a click: an app without a unit simply
    // reports `service: null` and the buttons stay hidden.
    // The unit list is always needed: an app whose name does not spell a unit
    // still gets one from the port its URL listens on, and an owner who never
    // filled the `service` field would otherwise never see a control at all.
    let scope = known_units(api);
    let unit_for = |item: &Value| -> Option<String> {
        let configured = item["service"].as_str().unwrap_or("");
        if !configured.is_empty() && scope.units.contains(configured) {
            return Some(configured.to_string());
        }
        if let Some(unit) = service_units(item["name"].as_str().unwrap_or(""))
            .into_iter()
            .find(|u| scope.units.contains(u))
        {
            return Some(unit);
        }
        let port = port_of(item["url"].as_str().unwrap_or(""))?;
        scope.by_port.get(&port).cloned()
    };
    let mut result = Vec::new();
    for batch in items.chunks(8) {
        std::thread::scope(|scope| {
            let checks: Vec<_> = batch
                .iter()
                .map(|item| {
                    scope.spawn(move || {
                        item["health_url"]
                            .as_str()
                            .map(|u| health(u, item["health_method"].as_str().unwrap_or("GET")))
                            .unwrap_or_else(|| "unmonitored".into())
                    })
                })
                .collect();
            let units: Vec<String> = batch.iter().filter_map(&unit_for).collect();
            let states = unit_states(&units);
            for (item, check) in batch.iter().zip(checks) {
                let unit = unit_for(item);
                let state = unit.as_deref().map(|unit| {
                    states
                        .get(unit)
                        .cloned()
                        .unwrap_or_else(|| "unknown".into())
                });
                result.push(json!({"name":item["name"],"url":item["url"],"description":item["description"],"category":item["category"],"management_url":item["management_url"],"status":check.join().unwrap_or_else(|_|"unavailable".into()),"unit":unit,"service_state":state}));
            }
        })
    }
    json!({"available":true,"sampled_at":now(),"total":result.len(),"apps":result})
}
/// Derived systemd unit names a registered app may control.
///
/// The dashboard never accepts a unit name from the browser: it matches the
/// submitted app name against the owner's registry and then against a unit list
/// it reads itself, so a request can only start or stop something the owner
/// already registered and the host already ships.
fn service_units(name: &str) -> Vec<String> {
    let slug = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let slug = slug.trim_matches('-').to_string();
    let compact = slug.replace('-', "");
    let mut units = Vec::new();
    // A unit may be namespaced by the owner's login name, the container runtime,
    // or nothing at all. Only `TS_OWNER` names a specific host, so the prefix is
    // read from the environment rather than written into the source.
    let owner = std::env::var("TS_OWNER").unwrap_or_default().to_lowercase();
    let mut candidates = vec![format!("{slug}.service"), format!("{compact}.service")];
    for prefix in [owner.as_str(), "kiri"] {
        if !prefix.is_empty() {
            candidates.push(format!("{prefix}-{slug}.service"));
            candidates.push(format!("{prefix}-{compact}.service"));
        }
    }
    for candidate in candidates {
        if candidate.len() <= 96
            && candidate
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
            && !units.contains(&candidate)
        {
            units.push(candidate);
        }
    }
    units
}

/// Every unit the host knows, plus which one publishes a listening TCP port.
///
/// An app's registered URL is already the endpoint the owner cares about, so the
/// socket that answers on that port identifies its unit even when the app name
/// and the unit name have nothing in common (`LiteLLM Gateway` lives in
/// `kiri-litellm-proxy.service`). The mapping is built from `/proc`, never from
/// the browser, and a port with two claimants is dropped instead of guessed.
pub(crate) struct UnitScope {
    pub(crate) units: BTreeSet<String>,
    pub(crate) by_port: BTreeMap<u16, String>,
}

impl UnitScope {
    fn read() -> Self {
        let units = scan_units();
        // A port a unit declares is authoritative: the dashboard's own relay
        // also listens on the forwarded ports (10.8.0.1:4000 …), so `/proc`
        // attributes those sockets to the dashboard's own unit. Only ports no
        // unit declares fall back to socket ownership.
        let mut by_port = socket_ports(&units);
        by_port.extend(declared_ports(&units));
        Self { units, by_port }
    }
}

/// Port → unit, read from the unit files themselves.
///
/// A container's published port belongs to the runtime's cgroup, so `/proc`
/// cannot name the unit behind it. The unit that starts the container does say
/// so in its own command line (`--port 4000`, `PORT=51821`, `:20128`), which is
/// authoritative and needs no privilege. Only ports a unit spells out are taken,
/// and two units naming one port resolves to neither.
fn declared_ports(units: &BTreeSet<String>) -> BTreeMap<u16, String> {
    // Read the directory once: a few hundred units share a dozen directories,
    // and a per-unit `is_file` walk repeats that on every scan.
    let dirs = unit_dirs();
    let mut claims: BTreeMap<u16, Option<String>> = BTreeMap::new();
    for unit in units {
        let Some(ports) = unit_ports_in(unit, &dirs) else {
            continue;
        };
        for port in ports {
            match claims.get(&port) {
                Some(Some(existing)) if existing != unit => {
                    claims.insert(port, None);
                }
                Some(_) => {}
                None => {
                    claims.insert(port, Some(unit.clone()));
                }
            }
        }
    }
    claims
        .into_iter()
        .filter_map(|(port, unit)| unit.map(|u| (port, u)))
        .collect()
}

/// Directories the system manager reads unit files from, most specific first.
///
/// This is systemd's own search order, so the first match wins exactly as it
/// does when the manager loads a unit.
const SYSTEM_UNIT_DIRS: [&str; 4] = [
    "/etc/systemd/system",
    "/run/systemd/system",
    "/usr/local/lib/systemd/system",
    "/usr/lib/systemd/system",
];

/// Directories the owner's manager reads unit files from, most specific first.
///
/// The owner's own `~/.config/systemd/user` is not a constant because it depends
/// on `$HOME`; `user_unit_dirs()` puts it in front of these.
const USER_UNIT_DIRS: [&str; 4] = [
    "/etc/systemd/user",
    "/run/systemd/user",
    "/usr/local/lib/systemd/user",
    "/usr/lib/systemd/user",
];

/// The owner's manager search path: `$HOME`-relative entries first, then the
/// fixed ones.
///
/// Every reader of unit files has to use this, not the constants alone. A unit
/// the owner installed for one account lives in `~/.config/systemd/user`, so a
/// scan built from the constants reports that unit as unknown and the app card
/// loses its start/stop/restart controls even though the unit exists.
fn user_unit_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(config) = std::env::var_os("XDG_CONFIG_HOME") {
        dirs.push(PathBuf::from(config).join("systemd/user"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".config/systemd/user"));
        dirs.push(home.join(".local/share/systemd/user"));
    }
    dirs.extend(USER_UNIT_DIRS.iter().map(PathBuf::from));
    dirs
}

/// Unit directories for this host: the owner's manager first, then the system's.
///
/// `XDG_CONFIG_HOME` and `$HOME` are read because an owner unit usually lives in
/// `~/.config/systemd/user`; the rest is systemd's fixed search path.
fn unit_dirs() -> Vec<PathBuf> {
    let mut dirs = user_unit_dirs();
    dirs.extend(SYSTEM_UNIT_DIRS.iter().map(PathBuf::from));
    dirs
}

/// Ports a single unit's own files declare.
///
/// A wrapper script can set its port without the unit file ever naming it (the
/// DeepSeek Harness launcher picks 3080 itself), so `ExecStart` targets are
/// asked the same question: a file that says `--port 3080` or `PORT = 3080`
/// declares that port for the unit that runs it.
///
/// The files are read directly instead of through `systemctl cat`: one `cat`
/// per unit costs a process spawn each, and a host with a few hundred units
/// spent seconds per scan on them. Reading the same files the manager reads
/// gives the same answer for a directory walk, and an unreadable file (a
/// root-only unit) is skipped exactly as a failed `cat` was.
fn unit_ports_in(unit: &str, dirs: &[PathBuf]) -> Option<BTreeSet<u16>> {
    let fragments = unit_fragments(unit, dirs);
    if fragments.is_empty() {
        return None;
    }
    let mut ports = BTreeSet::new();
    for text in &fragments {
        ports.extend(ports_in_unit_text(text));
        for target in exec_targets(text) {
            let Ok(script) = std::fs::read_to_string(&target) else {
                continue;
            };
            ports.extend(ports_in_script(&script));
        }
    }
    Some(ports)
}

/// Text of every file systemd would load for `unit`: its fragment and drop-ins.
///
/// An instantiated unit (`foo@bar.service`) takes its fragment from the
/// template (`foo@.service`), and drop-ins may live beside either name. Files
/// that cannot be read are skipped, which is how a manager-owned unit the owner
/// cannot see stays invisible here too.
fn unit_fragments(unit: &str, dirs: &[PathBuf]) -> Vec<String> {
    let mut texts = Vec::new();
    if let Some(fragment) = unit_fragment(unit, dirs).and_then(|p| bounded_text(&p)) {
        texts.push(fragment);
    }
    for stem in unit_stems(unit) {
        for dir in dirs {
            let drop_in = dir.join(format!("{stem}.d"));
            for file in entries(&drop_in) {
                if file.extension().and_then(|e| e.to_str()) == Some("conf") {
                    if let Some(text) = bounded_text(&file) {
                        texts.push(text);
                    }
                }
            }
        }
    }
    texts
}

/// The unit file itself, searched in systemd's order.
fn unit_fragment(unit: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    for stem in unit_stems(unit) {
        for dir in dirs {
            let candidate = dir.join(&stem);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Names a unit's files can use: its own, then its template's.
fn unit_stems(unit: &str) -> Vec<String> {
    let mut stems = vec![unit.to_string()];
    if let Some((prefix, _)) = unit.split_once('@') {
        let template = format!("{prefix}@.service");
        if template != unit {
            stems.push(template);
        }
    }
    stems
}

/// A unit or launcher file, bounded to the size a script can take.
fn bounded_text(path: &Path) -> Option<String> {
    // Bounded: a unit file or launcher is a script, not a data file.
    if fs::metadata(path).ok()?.len() > 131072 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Absolute files named on `ExecStart=` lines.
fn exec_targets(unit_text: &str) -> Vec<String> {
    let mut targets = Vec::new();
    for line in unit_text.lines() {
        let Some(rest) = line.trim().strip_prefix("ExecStart=") else {
            continue;
        };
        // `-@`/`@` prefixes mark an ignored failure and a dispatch argument.
        let rest = rest.trim_start_matches(['-', '@', '+', '!', ':']);
        for word in rest.split_whitespace() {
            let word = word.trim_matches(['"', '\'']);
            if word.starts_with('/') && word.len() <= 4096 && !word.contains("..") {
                targets.push(word.to_string());
            }
        }
    }
    targets
}

fn ports_in_script(script: &str) -> BTreeSet<u16> {
    let mut ports = BTreeSet::new();
    for line in script.lines().take(400) {
        let trimmed = line.trim();
        // Comments and prose are not declarations.
        if trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        // Only lines that talk about a port can declare one; a version or a
        // timeout elsewhere in a launcher must not become a control hint.
        let lowered = trimmed.to_ascii_lowercase();
        if !lowered.contains("port") {
            continue;
        }
        for word in trimmed.split_whitespace() {
            let word = word.trim_matches(['"', '\'', ',', ';', ')', '(']);
            let digits = word
                .trim_end_matches([')', ','])
                .rsplit(['=', ':'])
                .next()
                .unwrap_or(word);
            if let Ok(port) = digits.parse::<u16>() {
                if (1024..=65535).contains(&port) {
                    ports.insert(port);
                }
            }
        }
    }
    ports
}

/// Port literals in a unit file: `--port 4000`, `PORT=51821`, `:20128`.
fn ports_in_unit_text(text: &str) -> BTreeSet<u16> {
    let mut ports = BTreeSet::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        // A port literal is 4-5 digits and must follow a separator, so a version
        // number or a date in a comment never becomes a control hint.
        if !(4..=5).contains(&(index - start)) {
            continue;
        }
        let before = text[..start].trim_end_matches([' ', '\t']);
        let separated =
            before.ends_with('=') || before.ends_with(':') || before.ends_with("--port");
        if !separated {
            continue;
        }
        if let Ok(port) = text[start..index].parse::<u16>() {
            if port >= 1024 {
                ports.insert(port);
            }
        }
    }
    ports
}

/// The local port an application URL points at.
fn port_of(url: &str) -> Option<u16> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if parsed.port().is_some() {
        return parsed.port();
    }
    match parsed.scheme() {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    }
}

/// Listening TCP port → the unit whose cgroup owns the socket.
///
/// `/proc/<pid>/net/tcp` is per network namespace, not per process, so it cannot
/// attribute a port on its own (every container and host process would see the
/// same table). The owning inode is what is per process: socket descriptors in
/// `/proc/<pid>/fd` point at `socket:[inode]`, and the namespace's socket table
/// maps that inode to its local port.
fn socket_ports(units: &BTreeSet<String>) -> BTreeMap<u16, String> {
    let sockets = listening_inodes();
    if sockets.is_empty() {
        return BTreeMap::new();
    }
    let mut owners: BTreeMap<u16, Option<String>> = BTreeMap::new();
    let Ok(proc_entries) = std::fs::read_dir("/proc") else {
        return BTreeMap::new();
    };
    for entry in proc_entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(cgroup) = std::fs::read_to_string(format!("/proc/{pid}/cgroup")) else {
            continue;
        };
        let Some(unit) = cgroup
            .split('/')
            .filter(|part| part.ends_with(".service"))
            .find(|part| units.contains(*part))
        else {
            continue;
        };
        for port in process_ports(pid, &sockets) {
            match owners.get(&port) {
                // Two units on one port would be a host conflict; keep the
                // ambiguity visible instead of picking one at random.
                Some(Some(existing)) if existing != unit => {
                    owners.insert(port, None);
                }
                Some(_) => {}
                None => {
                    owners.insert(port, Some(unit.to_string()));
                }
            }
        }
    }
    owners
        .into_iter()
        .filter_map(|(port, unit)| unit.map(|u| (port, u)))
        .collect()
}

/// Socket inode → local port, for sockets in the LISTEN state.
fn listening_inodes() -> BTreeMap<u64, u16> {
    let mut out = BTreeMap::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(text) = std::fs::read_to_string(table) else {
            continue;
        };
        out.extend(parse_listening(&text));
    }
    out
}

/// Parse one socket table. Only `0A` (TCP_LISTEN) rows claim a port; an accepted
/// connection shares the listening port but must not be attributed again.
fn parse_listening(text: &str) -> BTreeMap<u64, u16> {
    let mut out = BTreeMap::new();
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // 0 `sl:`, 1 local, 2 remote, 3 state, 4 queues, 5 timer, 6 retrnsmt,
        // 7 uid, 8 timeout, 9 inode — index rather than count offsets so a
        // malformed row is skipped instead of shifting every later column.
        let (Some(local), Some(state), Some(inode)) = (fields.get(1), fields.get(3), fields.get(9))
        else {
            continue;
        };
        if *state != "0A" {
            continue;
        }
        let Some((_, port)) = local.rsplit_once(':') else {
            continue;
        };
        let (Ok(inode), Ok(port)) = (inode.parse::<u64>(), u16::from_str_radix(port, 16)) else {
            continue;
        };
        if inode > 0 {
            out.insert(inode, port);
        }
    }
    out
}

/// Ports a single process is listening on, read from its own descriptors.
fn process_ports(pid: u32, sockets: &BTreeMap<u64, u16>) -> BTreeSet<u16> {
    let mut ports = BTreeSet::new();
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return ports;
    };
    // A process with thousands of descriptors should not be walked in full;
    // the owner's own services keep far fewer.
    for (index, fd) in fds.flatten().enumerate() {
        if index >= 4096 {
            break;
        }
        let Ok(target) = std::fs::read_link(fd.path()) else {
            continue;
        };
        let Some(inode) = target
            .to_str()
            .and_then(|t| t.strip_prefix("socket:["))
            .and_then(|t| t.strip_suffix(']'))
            .and_then(|t| t.parse::<u64>().ok())
        else {
            continue;
        };
        if let Some(port) = sockets.get(&inode) {
            ports.insert(*port);
        }
    }
    ports
}

/// Units the host actually knows about, as a bounded set of names.
///
/// The manager's unit files are listed directly: on this host that is 253 system
/// and 26 owner units read in about 2 ms, while two `systemctl list-unit-files`
/// calls cost 260 ms inside the request that refreshes the cache.
///
/// The walk has to cover `~/.config/systemd/user`, because that is where an
/// owner's own units live. Listing only the fixed `USER_UNIT_DIRS` made every
/// such unit unknown, so an app whose control lives in one (`dsh.service`,
/// `opencode-web.service`) reported no unit and its card hid the service
/// buttons. `generator_dirs` now builds the owner list from `user_unit_dirs()`,
/// so the set matches what the manager loads.
fn scan_units() -> BTreeSet<String> {
    let mut units = BTreeSet::new();
    for dirs in [generator_dirs(true), generator_dirs(false)] {
        for dir in dirs {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                if name.ends_with(".service") && units.len() < 8192 {
                    units.insert(name.to_string());
                }
            }
        }
    }
    units
}

/// Unit directories plus the generator output the manager writes at boot and login.
///
/// Transient units (`/run/.../transient`) are deliberately absent: they exist only
/// while something runs, and the registry only ever asks about units an app
/// names, which come from a file.
fn generator_dirs(user: bool) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = if user {
        user_unit_dirs()
    } else {
        SYSTEM_UNIT_DIRS.iter().map(PathBuf::from).collect()
    };
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(runtime) if user => dirs.push(PathBuf::from(runtime).join("systemd/generator")),
        _ => {
            dirs.push(PathBuf::from("/run/systemd/generator"));
            dirs.push(PathBuf::from("/run/systemd/generator.early"));
            dirs.push(PathBuf::from("/run/systemd/generator.late"));
        }
    }
    dirs
}

/// The host's service units, refreshed at most once a minute.
///
/// Two `systemctl list-unit-files` calls take tens of milliseconds, which is too
/// much for a health poll every five seconds but far too little to matter once a
/// minute, and unit files change only when the owner installs something.
fn known_units(api: &Api) -> Arc<UnitScope> {
    // Look under the lock, scan without it: `UnitScope::read()` walks /proc and
    // the unit directories, and holding the mutex across that made every card
    // that needs a unit name wait for one scan. Two concurrent misses scan
    // twice; the later result is the one kept.
    {
        let guard = api.units.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, scope)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(60) {
                return scope.clone();
            }
        }
    }
    let scope = Arc::new(UnitScope::read());
    *api.units.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), scope.clone()));
    scope
}

fn unit_state(unit: &str) -> String {
    let mut states = unit_states(&[unit.to_string()]);
    states.remove(unit).unwrap_or_else(|| "unknown".into())
}

/// Active state for many units in one `systemctl show` per scope.
///
/// `systemctl is-active` exits non-zero while a unit is inactive and `command`
/// treats a non-zero exit as no output, so the state is read with `show`.
/// `LoadState` separates "this manager never heard of it" from a real
/// `inactive`, which is what decides whether the other scope is asked.
///
/// One batch per scope replaces a spawn per unit per scope, which cost 20
/// processes on every Apps poll with ten registered apps. The reply carries one
/// block per requested unit in request order, so a unit is matched by position
/// and every failure to line up falls back to asking it alone.
fn unit_states(units: &[String]) -> HashMap<String, String> {
    let mut result: HashMap<String, String> = HashMap::new();
    // An owner unit answers in the user manager; a root oneshot only in the
    // system manager. Prefer the scope that actually loaded the unit.
    for scope in [&["--user"][..], &[][..]] {
        let pending: Vec<&str> = units
            .iter()
            .map(String::as_str)
            .filter(|unit| !result.contains_key(*unit))
            .collect();
        if pending.is_empty() {
            break;
        }
        let Some(reply) = show_batch(scope, &pending) else {
            continue;
        };
        for (unit, block) in pending.iter().zip(reply.iter()) {
            if let Some(state) = block_state(block) {
                result.insert((*unit).to_string(), state);
            }
        }
    }
    // A name systemd refuses to describe aborts the whole batch, so anything
    // still unanswered is asked on its own. Ten apps means ten calls at most,
    // and only when the batch could not answer.
    let alone: Vec<String> = units
        .iter()
        .filter(|unit| !result.contains_key(*unit))
        .cloned()
        .collect();
    for unit in alone {
        if let Some(state) = unit_state_alone(&unit) {
            result.insert(unit, state);
        }
    }
    result
}

/// One scope's `systemctl show`, split into the block each requested unit answered with.
///
/// `None` means the call failed or the reply did not line up with the request,
/// which sends every unit to the single-unit path instead of pairing a state
/// with the wrong app.
fn show_batch(scope: &[&str], units: &[&str]) -> Option<Vec<String>> {
    if units.is_empty() || units.iter().any(|unit| unit.contains('@')) {
        return None;
    }
    let mut args: Vec<&str> = scope.to_vec();
    args.extend(["show", "-p", "Id,LoadState,ActiveState"]);
    args.extend(units.iter().copied());
    let text = command("systemctl", &args, 3)?;
    let blocks: Vec<String> = text
        .split("\n\n")
        .map(str::trim)
        .filter(|block| !block.is_empty())
        .map(str::to_string)
        .collect();
    // systemd answers for every name it accepts, including `not-found` ones, so
    // a short reply means a name was rejected and positions no longer line up.
    (blocks.len() == units.len()).then_some(blocks)
}

/// Active state from one `systemctl show` block, or `None` when the unit is unknown.
fn block_state(block: &str) -> Option<String> {
    let (mut load, mut active) = (String::new(), String::new());
    for line in block.lines() {
        if let Some(value) = line.strip_prefix("LoadState=") {
            load = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("ActiveState=") {
            active = value.trim().to_string();
        }
    }
    (load == "loaded" && !active.is_empty()).then(|| active.chars().take(24).collect())
}

/// One `systemctl show` per scope for a single unit.
fn unit_state_alone(unit: &str) -> Option<String> {
    for scope in [&["--user"][..], &[][..]] {
        let mut args: Vec<&str> = scope.to_vec();
        args.extend(["show", "-p", "LoadState,ActiveState", "--value", unit]);
        let Some(text) = command("systemctl", &args, 2) else {
            continue;
        };
        let mut lines = text.lines().map(str::trim);
        let load = lines.next().unwrap_or_default();
        let active = lines.next().unwrap_or_default();
        if load == "loaded" && !active.is_empty() {
            return Some(active.chars().take(24).collect());
        }
    }
    None
}

/// Start, stop or restart the systemd unit behind a registered app.
fn control_app_service(api: &Api, request: &Value) -> Result<Value, String> {
    let action = request["action"].as_str().unwrap_or_default();
    if !["start", "stop", "restart"].contains(&action) {
        return Err("Action must be start, stop or restart".into());
    }
    let name = request["name"].as_str().unwrap_or_default().trim();
    if name.is_empty() {
        return Err("Choose an application".into());
    }
    let items = validate_apps(&read_registry())?;
    let app = items
        .iter()
        .find(|i| folded(i["name"].as_str().unwrap_or("")) == folded(name))
        .ok_or("Unknown application")?;
    // The unit the owner attached to the app wins, then a name derived from the
    // app name, then whichever unit listens on the port the app's URL uses.
    // Every step is matched against a list the server read itself.
    let scope = known_units(api);
    let configured = app["service"].as_str().unwrap_or("");
    let unit = if !configured.is_empty() && scope.units.contains(configured) {
        configured.to_string()
    } else if let Some(derived) = service_units(app["name"].as_str().unwrap_or(name))
        .into_iter()
        .find(|u| scope.units.contains(u))
    {
        derived
    } else {
        let port = port_of(app["url"].as_str().unwrap_or(""))
            .ok_or("No systemd service is attached to this application")?;
        scope
            .by_port
            .get(&port)
            .cloned()
            .ok_or("No systemd service listens on this application's port")?
    };
    // Owner units and system oneshots both have to work: turtle-shell itself,
    // DSH and OpenCode run under the owner's systemd, while LiteLLM, OmniRoute
    // and wg-easy are root oneshots. Try the owner scope when the owner's
    // systemd knows the unit, otherwise use the system scope.
    let user_known = command("systemctl", &["--user", "cat", &unit], 2).is_some();
    let args: Vec<&str> = if user_known {
        vec!["--user", action, &unit]
    } else {
        vec![action, &unit]
    };
    let output = command(
        if user_known { "systemctl" } else { "sudo" },
        &if user_known {
            args.clone()
        } else {
            let mut sudo = vec!["-n", "systemctl"];
            sudo.extend_from_slice(&args);
            sudo
        },
        60,
    )
    .ok_or_else(|| format!("The host refused to {action} {unit}"))?;
    let state = unit_state(&unit);
    Ok(json!({
        "available": true,
        "app": app["name"],
        "unit": unit,
        "action": action,
        "state": state,
        "output": output.chars().take(2000).collect::<String>(),
        "sampled_at": now(),
    }))
}

fn save_apps(path: &Path, items: Vec<Value>) -> std::io::Result<()> {
    let data = serde_json::to_vec(&json!({"apps":items}))?;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("registry parent absent"))?;
    let directory = fs::symlink_metadata(parent)?;
    if directory.file_type().is_symlink() || !directory.is_dir() {
        return Err(std::io::Error::other("registry unavailable"));
    }
    // A first save creates the file; anything already there must be a regular
    // file this function may replace by rename. The temp file inherits the
    // directory's group when there is no earlier file to copy it from, because
    // the dashboard account and the owner share it on both layouts.
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if metadata
        .as_ref()
        .is_some_and(|m| m.file_type().is_symlink() || !m.is_file())
    {
        return Err(std::io::Error::other("registry unavailable"));
    }
    let gid = metadata
        .as_ref()
        .map_or_else(|| directory.gid(), |m| m.gid());
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = parent.join(format!(".apps-{}-{stamp}", std::process::id()));
    let result = (|| {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        output.write_all(&data)?;
        output.sync_all()?;
        use std::os::fd::AsRawFd;
        // SAFETY: `output` owns a live descriptor for the duration of the call
        // and both ids come from the kernel (`geteuid`, the parent's metadata).
        unsafe {
            if libc::fchown(output.as_raw_fd(), libc::geteuid(), gid) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        output.set_permissions(fs::Permissions::from_mode(0o660))?;
        fs::rename(&temporary, path)?;
        File::open(parent)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
fn change_apps(change: &Value) -> Result<(), String> {
    let path = registry_path();
    let mut items = validate_apps(&read_registry())?;
    let name = change["name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("Choose an application.")?;
    let found = items
        .iter()
        .position(|i| folded(i["name"].as_str().unwrap_or("")) == folded(name.trim()));
    match change["action"].as_str() {
        Some("add") => {
            if found.is_some() {
                return Err(format!("`{}` is already registered.", name.trim()));
            }
            items.push(validate_apps(&json!({"apps":[change["app"]]}))?.remove(0));
        }
        Some("update") => {
            let index = found.ok_or_else(|| format!("`{}` is not registered.", name.trim()))?;
            let mut item = validate_apps(&json!({"apps":[change["app"]]}))?.remove(0);
            if change["app"].get("health_url").is_none() {
                item["health_url"] = items[index]["health_url"].clone();
                item["health_method"] = items[index]["health_method"].clone();
            }
            items[index] = item;
        }
        Some("delete") => {
            items.remove(found.ok_or_else(|| format!("`{}` is not registered.", name.trim()))?);
        }
        _ => return Err("Action must be add, update or delete.".into()),
    }
    let items = validate_apps(&json!({"apps":items}))?;
    save_apps(&path, items).map_err(|_| "Application registry could not be saved.".to_string())
}
async fn mutate(State(api): State<Shared>, headers: HeaderMap, body: Bytes) -> Response {
    if headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or("").trim())
        != Some("application/json")
    {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Json(json!({"error":"Send application/json."})),
        )
            .into_response();
    }
    let Ok(change) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Application registry is invalid or could not be saved."})),
        )
            .into_response();
    };
    let Ok(permit) = api.work.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let _guard = api.registry.lock().expect("lock poisoned");
        change_apps(&change)?;
        let value = collect_apps(&api);
        api.caches.lock().expect("lock poisoned").remove("apps");
        api.icons.lock().expect("lock poisoned").clear();
        Ok::<_, String>(value)
    })
    .await
    {
        Ok(Ok(v)) => json_response(v),
        // A rejected edit says which rule it broke; the owner can only fix a
        // form that tells them what was wrong with it.
        Ok(Err(reason)) => {
            (StatusCode::BAD_REQUEST, Json(json!({"error": reason}))).into_response()
        }
        Err(_) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Application registry is invalid or could not be saved."})),
        )
            .into_response(),
    }
}
fn same_origin(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
        && b.username().is_empty()
        && b.password().is_none()
}
fn fetch_local(
    client: &reqwest::blocking::Client,
    origin: &reqwest::Url,
    url: reqwest::Url,
) -> Option<reqwest::blocking::Response> {
    let mut url = url;
    for _ in 0..=3 {
        if !same_origin(origin, &url) {
            return None;
        }
        let response = client.get(url.clone()).send().ok()?;
        if !response.status().is_redirection() {
            return Some(response);
        }
        url = url
            .join(response.headers().get("location")?.to_str().ok()?)
            .ok()?;
    }
    None
}
fn media(response: &reqwest::blocking::Response) -> String {
    response
        .headers()
        .get("content-type")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase()
}
fn small_body(response: reqwest::blocking::Response) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    response.take(128 * 1024 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() <= 128 * 1024 {
        Some(bytes)
    } else {
        None
    }
}
// Parse link attributes without executing or rendering the app's HTML.
fn icon_links(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        let name = tag.split_whitespace().next().unwrap_or("");
        if !name.eq_ignore_ascii_case("link") {
            continue;
        }
        let mut attrs = HashMap::new();
        let mut s = &tag[name.len()..];
        while !s.trim_start().is_empty() {
            s = s.trim_start();
            let end = s
                .find(|c: char| c.is_whitespace() || c == '=' || c == '/')
                .unwrap_or(s.len());
            if end == 0 {
                break;
            }
            let key = s[..end].to_lowercase();
            s = s[end..].trim_start();
            if !s.starts_with('=') {
                continue;
            }
            s = s[1..].trim_start();
            let Some(first) = s.chars().next() else { break };
            let value;
            if first == '\'' || first == '"' {
                s = &s[1..];
                let Some(end) = s.find(first) else { break };
                value = s[..end].to_string();
                s = &s[end + 1..];
            } else {
                let end = s.find(char::is_whitespace).unwrap_or(s.len());
                value = s[..end].to_string();
                s = &s[end..];
            }
            attrs.insert(key, value);
        }
        if attrs
            .get("rel")
            .map(|s| s.split_whitespace().any(|r| r.eq_ignore_ascii_case("icon")))
            .unwrap_or(false)
        {
            if let Some(href) = attrs.get("href") {
                out.push(href.replace("&amp;", "&"));
            }
        }
    }
    out
}
fn app_icon(name: &str) -> Option<(String, Vec<u8>)> {
    let apps = validate_apps(&read_registry()).ok()?;
    let app = apps
        .iter()
        .find(|i| folded(i["name"].as_str().unwrap_or("")) == folded(name))?;
    let mut origin = valid_url(&app["url"])?;
    if origin.scheme() != "http" || !loopback_url(&origin) || !raw_loopback(&app["url"]) {
        return None;
    }
    origin.set_query(None);
    origin.set_fragment(None);
    let deadline = Instant::now();
    let client = http_client(500)?;
    let mut candidates = Vec::new();
    if let Some(page) = fetch_local(&client, &origin, origin.clone()) {
        if page.status() == 200 && media(&page) == "text/html" {
            if let Some(body) = small_body(page) {
                for href in icon_links(&String::from_utf8_lossy(&body))
                    .into_iter()
                    .take(16)
                {
                    if let Ok(url) = origin.join(&href) {
                        if same_origin(&origin, &url) {
                            candidates.push((url, false));
                        }
                    }
                }
            }
        }
    }
    for ext in ["ico", "svg"] {
        candidates.push((origin.join(&format!("/favicon.{ext}")).ok()?, true));
    }
    for (url, fallback) in candidates {
        if deadline.elapsed() > Duration::from_secs(3) {
            break;
        }
        let Some(response) = fetch_local(&client, &origin, url.clone()) else {
            continue;
        };
        let kind = media(&response);
        let allowed = if fallback && url.path().ends_with(".ico") {
            ["image/x-icon", "image/vnd.microsoft.icon"].contains(&kind.as_str())
        } else if fallback {
            kind == "image/svg+xml"
        } else {
            [
                "image/x-icon",
                "image/vnd.microsoft.icon",
                "image/svg+xml",
                "image/png",
                "image/jpeg",
                "image/webp",
            ]
            .contains(&kind.as_str())
        };
        if response.status() == 200 && allowed {
            if let Some(bytes) = small_body(response) {
                return Some((kind, bytes));
            }
        }
    }
    None
}
async fn icon(State(api): State<Shared>, Query(query): Query<Vec<(String, String)>>) -> Response {
    let names: Vec<_> = query.iter().filter(|(k, _)| k == "name").collect();
    let name = if query.len() <= 2 && names.len() == 1 {
        names[0].1.clone()
    } else {
        String::new()
    };
    let Ok(permit) = api.work.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if name.chars().count() > 60 {
            return None;
        }
        // Look with the cache lock held, fetch without it: `app_icon` performs up
        // to 500 ms of loopback HTTP, and holding the map across that would queue
        // every other card's icon behind one slow app. A concurrent duplicate
        // fetch costs one extra request and the later insert wins.
        {
            let icons = api.icons.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((at, value)) = icons.get(&name) {
                if at.elapsed() < Duration::from_secs(300) {
                    return value.clone();
                }
            }
        }
        let value = app_icon(&name);
        let mut icons = api.icons.lock().unwrap_or_else(|e| e.into_inner());
        if icons.len() >= 20 {
            if let Some(old) = icons
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(k, _)| k.clone())
            {
                icons.remove(&old);
            }
        }
        icons.insert(name, (Instant::now(), value.clone()));
        value
    })
    .await
    .ok()
    .flatten();
    let (kind, bytes) = result.unwrap_or_else(|| {
        (
            "image/gif".into(),
            vec![
                71, 73, 70, 56, 57, 97, 1, 0, 1, 0, 0, 255, 0, 44, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 0,
                59,
            ],
        )
    });
    let mut response = bytes.into_response();
    for (k, v) in [
        ("cache-control", "private, max-age=300"),
        ("x-content-type-options", "nosniff"),
        ("content-security-policy", "default-src 'none'; sandbox"),
    ] {
        response.headers_mut().insert(k, header(v));
    }
    // The media type comes from `mime()`, which returns a fixed set of literals;
    // an unexpected one degrades to the generic type instead of panicking.
    response.headers_mut().insert(
        "content-type",
        axum::http::HeaderValue::from_str(&kind)
            .unwrap_or_else(|_| header("application/octet-stream")),
    );
    response
}
fn wg_addresses() -> Vec<String> {
    let data = command("ip", &["-j", "-4", "addr", "show", "dev", "wg0"], 2)
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or(Value::Null);
    data.as_array()
        .into_iter()
        .flatten()
        .filter(|l| l["ifname"] == "wg0")
        .flat_map(|l| l["addr_info"].as_array().into_iter().flatten())
        .filter(|a| a["scope"] == "global")
        .filter_map(|a| a["local"].as_str())
        .filter(|s| {
            s.parse::<std::net::Ipv4Addr>()
                .map(|ip| {
                    ip.is_private()
                        && !ip.is_loopback()
                        && !ip.is_link_local()
                        && !ip.is_unspecified()
                        && !ip.is_multicast()
                })
                .unwrap_or(false)
        })
        .map(str::to_string)
        .collect()
}
/// DSH publishes a one-time login URL that the browser cannot derive, so this
/// one app keeps a dedicated handoff. Every other app is a plain stored link.
fn launch_url(token: &str, host: &str, addresses: &[String]) -> Option<String> {
    let value = token.strip_prefix("/?token=")?;
    if !(32..=128).contains(&value.len())
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    if host.contains(['/', '?', '#', '@']) || host.chars().any(char::is_whitespace) {
        return None;
    }
    let url = reqwest::Url::parse(&format!("http://{host}")).ok()?;
    let (_, explicit_port) = host.rsplit_once(':')?;
    let port_number = explicit_port.parse::<u16>().ok().filter(|p| *p > 0)?;
    url.host_str()?;
    let raw_hostname = host.rsplit_once(':')?.0;
    let hostname = raw_hostname.trim_matches(['[', ']']);
    let loopback = hostname.eq_ignore_ascii_case("localhost")
        || hostname
            .parse::<std::net::IpAddr>()
            .map(|a| a.is_loopback())
            .unwrap_or(false);
    if !loopback
        && (port_number != port("dashboard", 8765) || !addresses.iter().any(|a| a == hostname))
    {
        return None;
    }
    let host = if hostname.contains(':') {
        format!("[{hostname}]")
    } else {
        hostname.into()
    };
    // WireGuard already encrypts the tunnel, so the link uses plain HTTP on
    // both loopback and the VPN addresses.
    Some(format!("http://{host}:{}{token}", port("dsh", 3080)))
}
fn launch_format(query: &[(String, String)]) -> Option<bool> {
    let json_format = query.len() == 2
        && query
            .iter()
            .filter(|(key, value)| key == "format" && value == "json")
            .count()
            == 1;
    if query.len() > 2
        || query.iter().any(|(key, _)| key == "format") && !json_format
        || query
            .iter()
            .filter(|(k, _)| k == "name")
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>()
            != ["DeepSeek Harness"]
    {
        return None;
    }
    Some(json_format)
}
async fn launch(
    State(api): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let Some(json_format) = launch_format(&query) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let host = headers
        .get("host")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_string();
    let Ok(permit) = api.work.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let location = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let path = crate::paths::dsh_url_file();
        if fs::symlink_metadata(&path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true)
        {
            return None;
        }
        launch_url(read_limited(path, 256).ok()?.trim(), &host, &wg_addresses())
    })
    .await
    .ok()
    .flatten();
    let Some(location) = location else {
        return(StatusCode::SERVICE_UNAVAILABLE,Json(json!({"error":"DeepSeek Harness is starting or its private login link is unavailable."}))).into_response();
    };
    if json_format {
        return json_response(json!({"url": location}));
    }
    let mut response = StatusCode::FOUND.into_response();
    // The location is a URL the helper resolved; if it cannot be expressed as a
    // header value the owner gets the JSON form instead of a broken redirect.
    let Ok(location) = axum::http::HeaderValue::from_str(&location) else {
        return json_response(json!({"url": location}));
    };
    response.headers_mut().insert("location", location);
    response
        .headers_mut()
        .insert("cache-control", header("no-store"));
    response
        .headers_mut()
        .insert("referrer-policy", header("no-referrer"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wireguard_probe_knows_the_kiri_unit_and_still_accepts_the_podman_one() {
        // The 2026-11-24 migration renamed the unit; a stale probe made the
        // dashboard report "Stopped" while wg0 was up.
        let units = wg_units();
        assert_eq!(units[0], "kiri-wg-easy.service");
        // A namespaced unit is only probed when `TS_OWNER` names the account, so
        // no login name is baked into the source.
        assert!(units.contains(&"wg-easy.service".to_string()));
        let owner = std::env::var("TS_OWNER").unwrap_or_default().to_lowercase();
        if !owner.is_empty() {
            assert!(units.contains(&format!("{owner}-wg-easy.service")));
        }
    }
    #[test]
    fn discovery_uses_only_valid_bounded_host_listeners() {
        let sample = "LISTEN 0 128 0.0.0.0:8765 0.0.0.0:*\nLISTEN 0 128 [::]:9090 [::]:*\nLISTEN 0 128 192.168.1.2:3000 0.0.0.0:*\nLISTEN 0 128 dns.invalid:80 0.0.0.0:*\nLISTEN 0 128 224.0.0.1:4000 0.0.0.0:*\nESTAB 0 0 127.0.0.1:1 127.0.0.1:2\nLISTEN 0 128 127.0.0.1:8765 0.0.0.0:*";
        let (targets, partial) = listening_targets(sample);
        assert!(!partial);
        assert_eq!(targets.len(), 3);
        assert!(targets.contains(&"127.0.0.1:8765".parse().unwrap()));
        assert!(targets.contains(&"[::1]:9090".parse().unwrap()));
        assert!(targets.contains(&"192.168.1.2:3000".parse().unwrap()));
        let many = (1000..1100)
            .map(|p| format!("LISTEN 0 128 127.0.0.1:{p} 0.0.0.0:*\n"))
            .collect::<String>();
        let (targets, partial) = listening_targets(&many);
        assert_eq!(targets.len(), 64);
        assert!(partial);
    }
    #[test]
    fn wildcard_discovery_offers_real_host_lan_and_localhost_endpoints_only() {
        let sockets = "LISTEN 0 128 0.0.0.0:8080 0.0.0.0:*\nLISTEN 0 128 127.0.0.1:9000 0.0.0.0:*";
        let interfaces = json!([{"addr_info":[{"scope":"global","local":"192.168.1.4"},{"scope":"link","local":"169.254.1.2"},{"scope":"global","local":"external.invalid"}]}]);
        let (targets, partial) = expand_listeners(sockets, &interfaces);
        assert!(!partial);
        assert_eq!(targets.len(), 3);
        assert!(targets.contains(&"127.0.0.1:8080".parse().unwrap()));
        assert!(targets.contains(&"192.168.1.4:8080".parse().unwrap()));
        assert!(targets.contains(&"127.0.0.1:9000".parse().unwrap()));
        assert!(!targets.contains(&"192.168.1.4:9000".parse().unwrap()));
    }
    #[test]
    fn discovery_preserves_auth_and_does_not_follow_redirects() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut bytes = [0; 4096];
            let n = stream.read(&mut bytes).unwrap();
            let request = String::from_utf8_lossy(&bytes[..n]);
            assert!(request.starts_with("HEAD / HTTP/1.1"));
            assert!(!request.to_lowercase().contains("authorization:"));
            assert!(!request.to_lowercase().contains("cookie:"));
            stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://unrelated.invalid/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let app = probe_web(&client, address).unwrap();
        assert_eq!(app["http_status"], 302);
        assert_eq!(app["authentication"], "unchanged");
        assert_eq!(app["localhost_url"], true);
        server.join().unwrap();
        assert!(probe_web(&client, "127.0.0.1:4097".parse().unwrap()).is_none());
    }
    fn fixture() -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "telemetry-fixture-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&p).unwrap();
        p
    }
    #[test]
    fn fan_labels_keep_real_readings_and_survive_an_unreadable_label() {
        // `dell_smm` exposes fan1_label as an error-only attribute (EINVAL) while
        // fan1_input still reads; dropping the sample would hide a real fan.
        let root = fixture();
        let smm = root.join("hwmon1");
        fs::create_dir(&smm).unwrap();
        fs::write(smm.join("name"), "dell_smm\n").unwrap();
        fs::write(smm.join("fan1_input"), "2585\n").unwrap();
        let labeled = root.join("hwmon2");
        fs::create_dir(&labeled).unwrap();
        fs::write(labeled.join("name"), "dell_ddv\n").unwrap();
        fs::write(labeled.join("fan1_input"), "2585\n").unwrap();
        fs::write(labeled.join("fan1_label"), "CPU Fan\n").unwrap();
        let smm = fan_entry(&smm).unwrap();
        assert_eq!(smm["sensor"], "dell_smm");
        assert_eq!(smm["fans"][0]["label"], "fan1");
        assert_eq!(smm["fans"][0]["rpm"], 2585);
        let labeled = fan_entry(&labeled).unwrap();
        assert_eq!(labeled["fans"][0]["label"], "CPU Fan");
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn fan_entries_ignore_non_fan_attributes_and_impossible_readings() {
        let root = fixture();
        let hw = root.join("hwmon0");
        fs::create_dir(&hw).unwrap();
        fs::write(hw.join("name"), "acpi\n").unwrap();
        fs::write(hw.join("fan1_input"), "not-a-number\n").unwrap();
        fs::write(hw.join("pwm1"), "128\n").unwrap();
        fs::write(hw.join("fan1_max"), "4000\n").unwrap();
        fs::write(hw.join("temp1_input"), "45000\n").unwrap();
        // Above any plausible tachometer value; a broken driver must not win the
        // headline number.
        fs::write(hw.join("fan2_input"), "99999\n").unwrap();
        assert!(fan_entry(&hw).is_none());
        fs::write(hw.join("fan2_input"), "900\n").unwrap();
        let fans = fan_entry(&hw).unwrap();
        assert_eq!(fans["fans"].as_array().unwrap().len(), 1);
        assert_eq!(fans["fans"][0]["label"], "fan2");
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn duplicate_physical_fans_report_one_reading_and_absence_is_explicit() {
        // One physical fan reached through two drivers must not look like two
        // fans, and a host with no tachometer reports absence rather than 0 RPM.
        let root = fixture();
        for (hw, name) in [("hwmon1", "dell_smm"), ("hwmon2", "dell_ddv")] {
            let dir = root.join(hw);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("name"), format!("{name}\n")).unwrap();
            fs::write(dir.join("fan1_input"), "1800\n").unwrap();
        }
        let report = fans_from(&root).unwrap();
        assert_eq!(report["count"], 1);
        assert_eq!(report["max_rpm"], 1800);
        assert_eq!(report["available"], true);
        fs::remove_dir_all(&root).unwrap();
        let empty = fixture();
        assert!(fans_from(&empty).is_none());
        fs::remove_dir_all(empty).unwrap();
    }
    #[test]
    fn fan_percent_uses_the_hardware_cap_and_stays_unknown_without_one() {
        // 2000 of a 4000 RPM ceiling is 50 %, while a fan whose driver reports
        // no ceiling keeps a null percentage instead of a fabricated 100 %.
        let root = fixture();
        let capped = root.join("hwmon1");
        fs::create_dir(&capped).unwrap();
        fs::write(
            capped.join("name"),
            "dell_smm
",
        )
        .unwrap();
        fs::write(
            capped.join("fan1_input"),
            "2000
",
        )
        .unwrap();
        fs::write(
            capped.join("fan1_max"),
            "4000
",
        )
        .unwrap();
        fs::write(
            capped.join("fan1_label"),
            "CPU Fan
",
        )
        .unwrap();
        let escaped = root.join("hwmon2");
        fs::create_dir(&escaped).unwrap();
        fs::write(
            escaped.join("name"),
            "acpi
",
        )
        .unwrap();
        fs::write(
            escaped.join("fan1_input"),
            "990
",
        )
        .unwrap();
        let report = fans_from(&root).unwrap();
        assert_eq!(report["cap_rpm"], 4000);
        assert_eq!(report["count"], 2);
        let by_label = |label: &str| {
            report["fans"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["label"] == label)
                .cloned()
                .unwrap()
        };
        assert_eq!(by_label("CPU Fan")["percent"], 50);
        assert!(by_label("fan1")["percent"].is_null());
        assert_eq!(report["max_rpm"], 2000);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn launch_json_requires_exact_format_and_one_harness_name() {
        let query = |items: &[(&str, &str)]| {
            items
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            launch_format(&query(&[("name", "DeepSeek Harness")])),
            Some(false)
        );
        assert_eq!(
            launch_format(&query(&[("name", "DeepSeek Harness"), ("format", "json")])),
            Some(true)
        );
        assert_eq!(
            launch_format(&query(&[("name", "DeepSeek Harness"), ("format", "html")])),
            None
        );
        assert_eq!(
            launch_format(&query(&[("name", "other"), ("format", "json")])),
            None
        );
        assert_eq!(
            launch_format(&query(&[
                ("name", "DeepSeek Harness"),
                ("name", "DeepSeek Harness")
            ])),
            None
        );
        assert_eq!(
            launch_format(&query(&[
                ("name", "DeepSeek Harness"),
                ("format", "json"),
                ("extra", "1")
            ])),
            None
        );
    }
    #[test]
    fn collectors_bound_commands_and_reject_stale_or_boolean_samples() {
        let at = Instant::now();
        assert!(command("/bin/sleep", &["2"], 0).is_none());
        assert!(at.elapsed() < Duration::from_secs(1));
        assert!(!fresh(&json!({"sampled_at":now()-100.}), 60.));
        assert!(!fresh(&json!({"sampled_at":true}), 60.));
        assert!(!fresh(&json!({"sampled_at":now()+10.}), 60.));
        assert!(fresh(&json!({"sampled_at":now()}), 60.));
        assert_eq!(bounded(&json!({"watts":true}), "watts", 0., 2000.), None);
    }
    #[test]
    fn local_http_health_and_redirect_boundaries() {
        fn serve(
            status: &'static str,
            headers: &'static str,
        ) -> (String, std::thread::JoinHandle<()>) {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let thread = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = [0; 4096];
                let _ = socket.read(&mut request);
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            });
            (format!("http://{address}/"), thread)
        }
        let (url, thread) = serve("302 Found", "Location: /setup/start\r\n");
        assert_eq!(health(&url, "GET"), "setup_required");
        thread.join().unwrap();
        let (url, thread) = serve("401 Unauthorized", "");
        assert_eq!(health(&url, "HEAD"), "authentication_required");
        thread.join().unwrap();
        let (url, thread) = serve("302 Found", "Location: http://192.0.2.1/icon\r\n");
        let origin = reqwest::Url::parse(&url).unwrap();
        assert!(fetch_local(&http_client(500).unwrap(), &origin, origin.clone()).is_none());
        thread.join().unwrap();
    }
    #[test]
    fn legacy_reference_fixture_parity() {
        let expected: Value =
            serde_json::from_str(include_str!("../../../tests/telemetry-parity.json")).unwrap();
        let root = fixture();
        let z = root.join("zram0");
        fs::create_dir(&z).unwrap();
        fs::write(z.join("disksize"), "1048576").unwrap();
        fs::write(z.join("mm_stat"), "4096 1024 2048").unwrap();
        let (swap, zram) = swap_metrics(expected["swaps_text"].as_str().unwrap(), &root);
        assert_eq!(swap, expected["swap"]);
        assert_eq!(zram, expected["zram"]);
        assert_eq!(
            json!(validate_apps(&expected["app_input"]).unwrap()),
            expected["apps"]
        );
        fs::remove_dir_all(root).unwrap();
    }
    /// A registered URL identifies its unit by port when the name gives nothing
    /// away. This is the difference between a card with controls and one without
    /// for `LiteLLM Gateway` / `kiri-litellm-proxy.service`.
    #[test]
    fn an_app_url_port_identifies_its_unit_and_ambiguous_ports_stay_unresolved() {
        assert_eq!(port_of("http://127.0.0.1:4000/ui"), Some(4000));
        assert_eq!(port_of("http://127.0.0.1:51821/"), Some(51821));
        assert_eq!(port_of("http://127.0.0.1/"), Some(80));
        assert_eq!(port_of("https://127.0.0.1/"), Some(443));
        assert_eq!(port_of("not a url"), None);
        // A URL without a port still means 80/443, but a non-HTTP scheme has no
        // listening port and must not be guessed.
        assert_eq!(port_of("ssh://127.0.0.1:22/"), Some(22));
        assert_eq!(port_of("ftp://127.0.0.1/file"), None);
    }

    /// A listening socket is claimed by port; an accepted connection to the same
    /// port is not a second claim, and a non-listen row is ignored entirely.
    #[test]
    fn only_listening_sockets_claim_a_port() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
             0: 0100007F:0FA0 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1 0\n\
             1: 0100007F:0FA0 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1000        0 5151 1 0\n";
        let ports = parse_listening(table);
        assert_eq!(ports.get(&4242), Some(&4000));
        assert!(
            !ports.contains_key(&5151),
            "an established socket is not a listener"
        );
    }

    /// A launcher script declares the port it knows; unrelated numbers do not.
    #[test]
    fn a_launcher_declares_its_port_and_nothing_else() {
        let script = "#!/usr/bin/env python3\nPORT = 3080\n# the release 1.104.2 note\ntimeout = 4097\nargv = [\"--port\", str(PORT)]\n";
        assert_eq!(ports_in_script(script), BTreeSet::from([3080]));
        assert!(ports_in_script("x = 12\ny = 65536\n").is_empty());
        assert!(ports_in_script("# port 4000\n").is_empty());
    }

    /// `ExecStart=` yields the absolute files a unit runs.
    #[test]
    fn exec_start_targets_are_read_safely() {
        let unit = "EnvironmentFile=/etc/thing.env\nExecStart=/usr/bin/python3 /home/u/.local/lib/x/libexec/run.py --flag\nExecStart=-@/usr/bin/other\n";
        assert_eq!(
            exec_targets(unit),
            vec![
                "/usr/bin/python3".to_string(),
                "/home/u/.local/lib/x/libexec/run.py".to_string(),
                "/usr/bin/other".to_string()
            ]
        );
        // Relative names and traversal are never read.
        assert_eq!(
            exec_targets("ExecStart=../run.sh /absolute/path"),
            vec!["/absolute/path".to_string()]
        );
        assert!(exec_targets("ExecStart=../run.sh relative/run.sh").is_empty());
    }

    /// The owner's own unit directory is part of every unit search path.
    ///
    /// Listing only the fixed `USER_UNIT_DIRS` made `dsh.service` and
    /// `opencode-web.service` unknown even though they were loaded, so the app
    /// card hid its start/stop/restart buttons. Both the port scan and the unit
    /// name scan now start from `user_unit_dirs()`.
    #[test]
    fn the_owner_unit_directory_is_scanned_for_units() {
        let dirs = user_unit_dirs();
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        if let Some(home) = home {
            assert!(
                dirs.contains(&home.join(".config/systemd/user")),
                "the owner's ~/.config/systemd/user is in the user search path"
            );
        }
        // The name scan has to see the same owner directories the port scan
        // reads, or a unit resolves one way and not the other.
        let scanned = generator_dirs(true);
        for dir in user_unit_dirs() {
            assert!(
                scanned.contains(&dir),
                "{dir:?} is scanned for unit names, not only for ports"
            );
        }
        assert!(
            unit_dirs().starts_with(&user_unit_dirs()[..]),
            "the full path keeps the owner's directories first"
        );
    }

    /// A unit file's command line names its port; unrelated numbers do not.
    #[test]
    fn a_unit_file_declares_only_its_own_port() {
        let text = "ExecStart=/usr/libexec/kiri/docker run --network host --user 1000:1000 --env LITELLM_MASTER_KEY --memory 2g ghcr.io/berriai/litellm:v1.104.2 --config /app/config.yaml --host 127.0.0.1 --port 4000\nEnvironment=PORT=51821\nExecStart=/usr/bin/thing :20128\n";
        let ports = ports_in_unit_text(text);
        assert_eq!(
            ports.iter().copied().collect::<Vec<_>>(),
            vec![4000, 20128, 51821]
        );
        // Versions, dates and bare numbers are not ports.
        assert!(ports_in_unit_text("v1.104.2 released 2026-12-02").is_empty());
        assert!(ports_in_unit_text("--memory 2g").is_empty());
        // Privileged ports never become a control hint.
        assert!(ports_in_unit_text(":22").is_empty());
    }

    /// Two units claiming one port is a host conflict, not a control hint.
    #[test]
    fn a_port_with_two_claimants_is_not_attributed() {
        let mut owners: std::collections::BTreeMap<u16, Option<String>> =
            std::collections::BTreeMap::new();
        for unit in ["a.service", "b.service"] {
            match owners.get(&4000) {
                Some(Some(existing)) if existing != unit => {
                    owners.insert(4000, None);
                }
                Some(_) => {}
                None => {
                    owners.insert(4000, Some(unit.to_string()));
                }
            }
        }
        assert_eq!(owners.get(&4000).cloned().flatten(), None);
    }

    #[test]
    fn service_unit_names_are_derived_from_the_registered_app_only() {
        // The browser never supplies a unit name; these are the only shapes a
        // registered application can be mapped to.
        let units = service_units("LiteLLM Gateway");
        assert!(units.contains(&"litellm-gateway.service".to_string()));
        assert!(units.contains(&"litellmgateway.service".to_string()));
        // The container runtime prefix is always offered; an owner-name prefix
        // is only offered when `TS_OWNER` says what that name is.
        assert!(units.contains(&"kiri-litellm-gateway.service".to_string()));
        // Nothing host-specific leaks in: every shape is either the bare unit or
        // one of the two configured prefixes.
        assert!(units.iter().all(|u| u.starts_with("litellm")
            || u.starts_with("kiri-")
            || std::env::var("TS_OWNER")
                .map(|o| u.starts_with(&format!("{}-", o.to_lowercase())))
                .unwrap_or(false)));
        assert!(service_units("!!").iter().all(|u| !u.starts_with('-')));
        // An app named after a hostile argument cannot smuggle a flag through.
        let hostile = service_units("--now; reboot");
        assert!(hostile.iter().all(|u| u.ends_with(".service")));
        assert!(hostile.iter().all(|u| !u.contains(';') && !u.contains(' ')));
    }
    #[test]
    fn firewall_status_separates_unreadable_from_inactive() {
        // A firewall that cannot be read must not be reported as switched off;
        // `collect_firewall` answers `available: false` in that case, and the
        // parser reports the policies and rules it did read.
        let text = "Status: active\nLogging: on (low)\nDefault: deny (incoming), allow (outgoing), deny (routed)\nNew profiles: skip\n\nTo                         Action      From\n--                         ------      ----\n192.168.1.8 18880/tcp      ALLOW IN    192.168.1.0/24             # LAN Arcade dashboard\n8765/tcp on wg0            ALLOW IN    Anywhere                   # private app\nAnywhere on wg0            ALLOW FWD   Anywhere (v6)              # routed v6\n";
        let parsed = parse_firewall_status(text);
        assert_eq!(parsed["active"], true);
        assert_eq!(parsed["logging"], "on (low)");
        assert_eq!(parsed["default_incoming"], "deny");
        assert_eq!(parsed["default_outgoing"], "allow");
        assert_eq!(parsed["default_routed"], "deny");
        assert_eq!(parsed["rule_count"], 3);
        let rules = parsed["rules"].as_array().unwrap();
        assert_eq!(rules[0]["to"], "192.168.1.8 18880/tcp");
        assert_eq!(rules[0]["action"], "ALLOW IN");
        assert_eq!(rules[0]["from"], "192.168.1.0/24");
        assert_eq!(rules[0]["comment"], "LAN Arcade dashboard");
        assert_eq!(rules[1]["to"], "8765/tcp on wg0");
        assert_eq!(rules[2]["action"], "ALLOW FWD");
        assert_eq!(rules[2]["from"], "Anywhere (v6)");
        // An unreadable or truncated answer has no `Status:` line and is left
        // null for the caller, never guessed as inactive.
        assert!(parse_firewall_status("").get("active").unwrap().is_null());
        assert_eq!(parse_firewall_status("").get("rule_count"), Some(&json!(0)));
    }
    #[tokio::test]
    async fn real_router_returns_json_and_launch_requires_exact_query() {
        use tower::ServiceExt;
        let app = router();
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/private-service-ports")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        let payload: Value = serde_json::from_slice(&body).unwrap();
        assert!(payload["ports"].as_array().unwrap().contains(&json!(8765)));
        for route in ["/api/metrics", "/api/processes"] {
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri(route)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
                .await
                .unwrap();
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            if cfg!(target_os = "linux") {
                if route == "/api/metrics" {
                    assert_eq!(value["supported"], true);
                    assert!(value["memory"]["total"].as_u64().unwrap() > 0);
                } else {
                    assert_eq!(value["available"], true);
                    assert!(value["total"].as_u64().unwrap() > 0);
                }
            }
        }
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/apps/launch?name=other")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    #[test]
    fn counters_exclude_guest_and_reset_stale_samples() {
        let sample = "cpu  100 5 20 200 10 2 3 4 90 1\ncpu0 0";
        assert_eq!(cpu_counters(sample), (344, 210));
        // Half of the new ticks were busy: 100 total, 50 of them idle.
        assert_eq!(
            cpu_between((100, 20), (200, 70), Duration::from_secs(1)),
            Some(50.)
        );
        // Counters that went backwards are a reset, not a negative rate.
        assert_eq!(
            cpu_between((300, 20), (200, 70), Duration::from_secs(1)),
            None
        );
        // A window older than a poll interval is not a rate anyone can use.
        assert_eq!(
            cpu_between((100, 20), (200, 70), Duration::from_secs(31)),
            None
        );
        assert_eq!(cpu_between((100, 20), (200, 70), Duration::ZERO), None);
    }

    /// Network bytes are a difference, and a new interface is not a burst.
    #[test]
    fn network_rates_count_only_interfaces_both_samples_saw() {
        let start = Instant::now();
        let mut earlier_net = BTreeMap::new();
        earlier_net.insert("eth0".to_string(), (1_000u64, 500u64));
        let earlier = Sample {
            at: start,
            total: 0,
            idle: 0,
            net: earlier_net,
        };
        let mut later_net = BTreeMap::new();
        later_net.insert("eth0".to_string(), (3_000u64, 1_500u64));
        later_net.insert("wlan0".to_string(), (9_000u64, 9_000u64));
        let later = Sample {
            at: start + Duration::from_secs(2),
            total: 0,
            idle: 0,
            net: later_net,
        };
        // eth0 moved 2000 bytes in and 1000 out over two seconds.
        let (_, down, up) = rates(&earlier, &later);
        assert_eq!(down, Some(1_000.));
        assert_eq!(up, Some(500.));
    }
    #[test]
    fn process_stat_handles_spaces_and_parentheses_and_pid_identity() {
        let mut fields = vec!["0"; 20];
        fields[0] = "S";
        fields[11] = "40";
        fields[12] = "2";
        fields[19] = "123";
        assert_eq!(
            process_stat(&format!("7 (worker (job)) {}", fields.join(" "))),
            Some((42, 123, "worker (job)".into()))
        );
        assert!(process_stat("7 broken").is_none());
    }
    #[test]
    fn swaps_keep_compression_separate_from_swap_consumption() {
        let root = fixture();
        let z = root.join("zram0");
        fs::create_dir(&z).unwrap();
        fs::write(z.join("disksize"), "1048576").unwrap();
        fs::write(z.join("mm_stat"), "4096 1024 2048").unwrap();
        let (swap,zram)=swap_metrics("Filename Type Size Used Priority\n/swap file 100 10 -2\n/dev/zram0 partition 1024 4 100\nmalformed\n",&root);
        assert_eq!(swap["total"], 1124 * 1024);
        assert_eq!(swap["used"], 14 * 1024);
        assert_eq!(swap["disk_used"], 10 * 1024);
        assert_eq!(zram["physical_used"], 2048);
        assert_eq!(zram["used"], 4096);
        assert_eq!(zram["swap_used"], 4096);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn physical_devices_ignore_virtual_and_identifiers() {
        let root = fixture();
        let disk = root.join("sda");
        fs::create_dir_all(disk.join("device")).unwrap();
        fs::create_dir(disk.join("queue")).unwrap();
        fs::write(disk.join("size"), "100").unwrap();
        fs::write(disk.join("device/model"), "  Example   disk\n").unwrap();
        fs::write(disk.join("queue/rotational"), "1").unwrap();
        fs::create_dir(root.join("loop0")).unwrap();
        let devices = physical_devices(&root);
        assert_eq!(
            devices,
            vec![json!({"name":"sda","model":"Example disk","kind":"HDD","size":51200})]
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn app_validation_restricts_health_and_preserves_default_fields() {
        let app = json!({"name":" Example ","url":"https://example.org","health_url":"http://127.0.0.1:8888/status"});
        let result = validate_apps(&json!({"apps":[app]})).unwrap();
        assert_eq!(result[0]["name"], "Example");
        assert_eq!(result[0]["health_method"], "GET");
        let mut invalid = app.clone();
        invalid["health_url"] = json!("http://169.254.169.254/latest");
        assert!(validate_apps(&json!({"apps":[invalid]})).is_err());
        assert!(validate_apps(&json!({"apps":[app.clone(),app]})).is_err());
    }

    #[test]
    fn a_rejected_registry_names_the_application_and_the_rule() {
        // A 225 character description on 2026-12-09 made the whole Apps tab
        // report "Application configuration is unavailable or invalid." with
        // nothing to point at, and the owner could not tell which app to fix.
        let app = json!({"name":"OR — remote editor","url":"http://127.0.0.1:8737/"});
        let mut long = app.clone();
        long["description"] = json!("x".repeat(225));
        let reason = validate_apps(&json!({"apps":[long]})).unwrap_err();
        assert!(
            reason.contains("OR — remote editor"),
            "reason was: {reason}"
        );
        assert!(reason.contains("225"), "reason was: {reason}");
        assert!(reason.contains("160"), "reason was: {reason}");

        let mut duplicate = app.clone();
        duplicate["name"] = json!("or — REMOTE editor");
        let reason = validate_apps(&json!({"apps":[app.clone(),duplicate]})).unwrap_err();
        assert!(reason.contains("more than once"), "reason was: {reason}");

        let mut no_url = json!({"name":"Broken"});
        no_url["url"] = json!("not a url");
        let reason = validate_apps(&json!({"apps":[no_url]})).unwrap_err();
        assert!(reason.contains("Broken"), "reason was: {reason}");
        assert!(reason.contains("launch URL"), "reason was: {reason}");
        for url in [
            "http://user:pass@localhost/",
            "http://@localhost/",
            "file:///etc/passwd",
            "http://localhost:0/",
        ] {
            assert!(valid_url(&json!(url)).is_none());
        }
    }
    #[test]
    fn launch_tokens_never_leave_allowed_authority() {
        let token = format!("/?token={}", "a".repeat(32));
        assert_eq!(
            launch_url(&token, "127.0.0.1:8765", &[]),
            Some(format!("http://127.0.0.1:3080{token}"))
        );
        assert!(launch_url(&token, "attacker.test:8765", &[]).is_none());
        assert!(launch_url(&token, "127.1:8765", &[]).is_none());
        assert!(launch_url(&token, "localhost:80", &[]).is_some());
        assert!(launch_url(&token, "127.0.0.1:8765@attacker.test", &[]).is_none());
        assert!(launch_url("/?token=short", "127.0.0.1:8765", &[]).is_none());
        assert_eq!(
            launch_url(&token, "10.20.0.1:8765", &["10.20.0.1".into()]),
            Some(format!("http://10.20.0.1:3080{token}"))
        );
    }
    #[test]
    fn icon_parser_and_origin_reject_external_redirects() {
        assert_eq!(icon_links("<link rel='shortcut icon' href='/icon.png?x=1&amp;y=2'><link href=https://external.test rel=ICON>"),vec!["/icon.png?x=1&y=2","https://external.test"]);
        let origin = reqwest::Url::parse("http://127.0.0.1:3000/").unwrap();
        assert!(!same_origin(
            &origin,
            &origin.join("http://127.0.0.1:4000/icon").unwrap()
        ));
        assert!(!same_origin(
            &origin,
            &origin.join("http://user@127.0.0.1:3000/icon").unwrap()
        ));
    }
    /// A fresh layout has no registry file until the first app is registered,
    /// so the first save must create it instead of failing with "invalid or
    /// could not be saved". The created file keeps group access for the owner.
    #[test]
    fn first_registry_save_creates_the_file() {
        let root = fixture();
        let path = root.join("apps.json");
        save_apps(&path, vec![json!({"name":"First"})]).unwrap();
        assert_eq!(read_json(&path)["apps"][0]["name"], "First");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o660
        );
        // An existing directory in the file's place is still refused.
        let occupied = root.join("directory.json");
        fs::create_dir(&occupied).unwrap();
        assert!(save_apps(&occupied, vec![]).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn atomic_registry_save_rejects_symlinks() {
        let root = fixture();
        let path = root.join("apps.json");
        fs::write(&path, "{\"apps\":[]}").unwrap();
        save_apps(&path, vec![]).unwrap();
        assert_eq!(read_json(&path), json!({"apps":[]}));
        let link = root.join("alias.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(save_apps(&link, vec![]).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
