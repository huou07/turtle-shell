//! Owner-selected VPN relays. App authentication remains entirely with the app.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    os::{
        fd::AsRawFd,
        unix::{fs::OpenOptionsExt, net::UnixStream},
    },
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
#[derive(Clone, Serialize, Deserialize)]
struct Config {
    name: String,
    target: SocketAddr,
    port: u16,
}
#[derive(Default)]
struct Connections {
    stopped: bool,
    next: u64,
    sockets: BTreeMap<u64, (TcpStream, TcpStream)>,
}
struct Relay {
    wake: UnixStream,
    connections: Arc<Mutex<Connections>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for Relay {
    fn drop(&mut self) {
        let mut active = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        active.stopped = true;
        for (a, b) in active.sockets.values() {
            let _ = a.shutdown(Shutdown::Both);
            let _ = b.shutdown(Shutdown::Both);
        }
        drop(active);
        let _ = self.wake.write_all(&[1]);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
type Relays = BTreeMap<u16, Relay>;
fn manager() -> &'static Mutex<Relays> {
    static MANAGER: OnceLock<Mutex<Relays>> = OnceLock::new();
    MANAGER.get_or_init(|| Mutex::new(BTreeMap::new()))
}
fn config_path() -> PathBuf {
    std::env::var_os("TS_CONTROL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/var/lib/ts-control".into())
        .join("vpn-apps.json")
}
fn save(config: &[Config]) -> Result<(), String> {
    let path = config_path();
    let temporary = path.with_extension(crate::random_token()?);
    let bytes = serde_json::to_vec(config).map_err(|_| "VPN configuration encoding failed")?;
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, &path)?;
        // `rename` just succeeded, so the file exists; a path with no parent
        // would mean the config path is not absolute, which is a build defect.
        let parent = path
            .parent()
            .ok_or_else(|| std::io::Error::other("VPN configuration has no folder"))?;
        std::fs::File::open(parent)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result.map_err(|_| "Cannot save VPN configuration".into())
}
/// True when `port` is one of the relays the deployment file already owns.
///
/// The file is compiled into the binary, so a parse failure is a build defect
/// rather than a runtime condition: it yields "no built-in ports" instead of
/// taking the dashboard down.
fn builtin_port(port: u16) -> bool {
    let Ok(value) =
        serde_json::from_str::<Value>(include_str!("../../../deploy/private-services.json"))
    else {
        return false;
    };
    value["services"]
        .as_array()
        .is_some_and(|services| services.iter().any(|s| s["wireguard_port"] == port))
}
fn validate(config: &Config) -> Result<(), String> {
    if config.name.trim().is_empty()
        || config.name.chars().count() > 60
        || config.name.chars().any(char::is_control)
        || config.port < 1024
        || builtin_port(config.port)
        || config.target.port() == 4097
        || config.target.port() == 0
        || config.target.ip().is_unspecified()
        || config.target.ip().is_multicast()
    {
        return Err("Select a name, a host service and an unused VPN port from 1024 to 65535. Built-in relays and internal backends are reserved.".into());
    }
    Ok(())
}
fn start(config: Config, address: SocketAddr, interface: Option<&str>) -> Result<Relay, String> {
    let listener = TcpListener::bind(address)
        .map_err(|_| "VPN port unavailable. Check WireGuard and choose an unused port.")?;
    if let Some(interface) = interface {
        let interface = std::ffi::CString::new(interface).map_err(|_| "Invalid interface")?;
        // SAFETY: the socket is live, the option reads a NUL-terminated interface
        // name kept alive in `interface`, and the length matches the buffer.
        if unsafe {
            libc::setsockopt(
                listener.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_BINDTODEVICE,
                interface.as_ptr().cast(),
                interface.as_bytes_with_nul().len() as _,
            )
        } != 0
        {
            return Err("Cannot bind the relay exclusively to WireGuard".into());
        }
    }
    listener
        .set_nonblocking(true)
        .map_err(|_| "Cannot initialize VPN listener")?;
    let (wake, mut cancellation) =
        UnixStream::pair().map_err(|_| "Cannot initialize VPN cancellation")?;
    let connections = Arc::new(Mutex::new(Connections::default()));
    let active = connections.clone();
    let target = config.target;
    let thread = std::thread::spawn(move || {
        let mut descriptors = [
            libc::pollfd {
                fd: listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: cancellation.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        loop {
            // SAFETY: the array holds exactly the two entries passed as the
            // count, both initialised, and `poll` only writes `revents` into it.
            let ready = unsafe { libc::poll(descriptors.as_mut_ptr(), 2, -1) };
            if ready < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if descriptors[1].revents != 0 {
                let _ = cancellation.read(&mut [0]);
                break;
            }
            if descriptors[0].revents & libc::POLLIN == 0 {
                break;
            }
            if let Ok((client, _)) = listener.accept() {
                let active = active.clone();
                crate::bounded_spawn(move || {
                    let Ok(mut backend) =
                        TcpStream::connect_timeout(&target, Duration::from_secs(3))
                    else {
                        return;
                    };
                    let mut client = client;
                    let (Ok(mut a), Ok(mut b), Ok(held_client), Ok(held_backend)) = (
                        client.try_clone(),
                        backend.try_clone(),
                        client.try_clone(),
                        backend.try_clone(),
                    ) else {
                        return;
                    };
                    for socket in [&client, &backend] {
                        let _ = socket.set_write_timeout(Some(Duration::from_secs(180)));
                        let _ = socket.set_read_timeout(Some(Duration::from_secs(180)));
                    }
                    let id = {
                        let mut state = active.lock().unwrap_or_else(|e| e.into_inner());
                        if state.stopped {
                            return;
                        }
                        state.next = state.next.wrapping_add(1);
                        let id = state.next;
                        state.sockets.insert(id, (held_client, held_backend));
                        id
                    };
                    std::thread::scope(|scope| {
                        scope.spawn(move || {
                            let _ = std::io::copy(&mut a, &mut b);
                            let _ = b.shutdown(Shutdown::Write);
                        });
                        let _ = std::io::copy(&mut backend, &mut client);
                        let _ = client.shutdown(Shutdown::Write);
                    });
                    active
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .sockets
                        .remove(&id);
                });
            }
        }
    });
    Ok(Relay {
        wake,
        connections,
        thread: Some(thread),
    })
}
/// Build the `ufw` argument list for one relay port. `--force` is only valid
/// on `delete`; `ufw --force allow` is a syntax error, which is why the verb
/// is assembled separately instead of being prefixed.
fn ufw_rule_args<'a>(port: &'a str, add: bool) -> Vec<&'a str> {
    let mut args: Vec<&'a str> = Vec::new();
    if add {
        args.push("allow");
    } else {
        args.extend(["--force", "delete", "allow"]);
    }
    args.extend([
        "in",
        "on",
        "wg0",
        "to",
        "10.8.0.1",
        "port",
        port,
        "proto",
        "tcp",
        "comment",
        "ts-vpn-app",
    ]);
    args
}

/// Run `ufw` as the owner. Prefers a direct call and falls back to
/// `sudo -n`, so the relay ports work whether the owner keeps a
/// passwordless sudo rule for the dashboard account or not. Returns `None`
/// only when neither path can reach the firewall.
fn ufw(args: &[&str], seconds: u64) -> Option<String> {
    if let Some(output) = crate::telemetry::command("ufw", args, seconds) {
        return Some(output);
    }
    let mut sudo = vec!["-n", "ufw"];
    sudo.extend_from_slice(args);
    crate::telemetry::command("sudo", &sudo, seconds)
}

fn firewall(port: u16, add: bool) -> Result<(), String> {
    let Some(status) = ufw(&["status"], 3) else {
        // Neither a direct call nor passwordless sudo could reach `ufw`.
        // Without a firewall CLI we cannot open the relay port, and pretending
        // the change took effect would leave a dashboard that lists a relay
        // its peers can never reach. Refuse the change and say why instead.
        return Err(
            "The firewall is not manageable from the dashboard account. Add the WireGuard rule for this port as the owner, then add the relay again.".into(),
        );
    };
    if !status.lines().any(|line| line.trim() == "Status: active") {
        return Ok(());
    }
    let port = port.to_string();
    let added = ufw(&["show", "added"], 3).ok_or("Cannot inspect existing firewall rules")?;
    let matching: Vec<_> = added
        .lines()
        .filter(|line| {
            let words: Vec<_> = line.split_whitespace().collect();
            words.windows(2).any(|w| w == ["port", port.as_str()])
                && words.windows(2).any(|w| w == ["on", "wg0"])
                && words.windows(2).any(|w| w == ["to", "10.8.0.1"])
        })
        .collect();
    if add && !matching.is_empty() {
        return Err("A firewall rule already uses this relay port. Choose another port to preserve the existing rule.".into());
    }
    if !add && !matching.iter().any(|line| line.contains("ts-vpn-app")) {
        return Ok(());
    }
    let args = ufw_rule_args(&port, add);
    ufw(&args, 5)
        .ok_or_else(|| "Could not update the WireGuard-only firewall rule".into())
        .map(|_| ())
}
fn read_configs() -> Result<Vec<Config>, String> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(config_path())
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("Cannot read VPN configuration".into()),
    };
    if file
        .metadata()
        .map_err(|_| "Cannot inspect VPN configuration")?
        .len()
        > 65536
    {
        return Err("VPN configuration exceeds size limit".into());
    }
    let configs: Vec<Config> = serde_json::from_reader(file.take(65537)).map_err(|_| {
        "Invalid VPN configuration; restore the control-plane backup before changing relays"
    })?;
    if configs.len() > 20 {
        return Err("VPN configuration exceeds relay limit".into());
    }
    let mut ports = std::collections::BTreeSet::new();
    for config in &configs {
        validate(config)?;
        if !ports.insert(config.port) {
            return Err("Duplicate VPN port".into());
        }
    }
    Ok(configs)
}
pub fn restore() {
    let mut relays = manager().lock().unwrap_or_else(|e| e.into_inner());
    let Ok(configs) = read_configs() else { return };
    if configs.is_empty() {
        return;
    }
    let targets = host_targets();
    for config in configs {
        if !targets.contains(&config.target) {
            continue;
        }
        if let Ok(relay) = start(
            config.clone(),
            ([10, 8, 0, 1], config.port).into(),
            Some("wg0"),
        ) {
            relays.insert(config.port, relay);
        }
    }
}
fn host_targets() -> Vec<SocketAddr> {
    crate::telemetry::host_web_targets()
        .map(|s| s.0)
        .unwrap_or_default()
}
pub fn control(op: &str, v: &Value) -> Result<Value, String> {
    let mut relays = manager().lock().unwrap_or_else(|e| e.into_inner());
    let mut configs = read_configs()?;
    match op {
        "vpn_apps_status" => {}
        "vpn_apps_add" => {
            if std::env::var("TS_RELAYS").as_deref() == Ok("false") {
                return Err("VPN changes are disabled in this fixture".into());
            }
            let config: Config = serde_json::from_value(v["config"].clone())
                .map_err(|_| "Select a detected service and VPN port")?;
            validate(&config)?;
            if configs.len() >= 20 || configs.iter().any(|c| c.port == config.port) {
                return Err("VPN relay limit reached or port already configured".into());
            }
            if !host_targets().contains(&config.target) {
                return Err("The selected service is no longer listening on this host. Detect services again.".into());
            }
            // Do not chain relays into other VPN relays.
            if config.target.ip() == std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 8, 0, 1)) {
                return Err("Select the original local or LAN listener, not a VPN relay".into());
            }
            let relay = start(
                config.clone(),
                ([10, 8, 0, 1], config.port).into(),
                Some("wg0"),
            )?;
            firewall(config.port, true)?;
            configs.push(config.clone());
            if let Err(error) = save(&configs) {
                let _ = firewall(config.port, false);
                return Err(error);
            }
            relays.insert(config.port, relay);
        }
        "vpn_apps_remove" => {
            if std::env::var("TS_RELAYS").as_deref() == Ok("false") {
                return Err("VPN changes are disabled in this fixture".into());
            }
            let port = v["port"]
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .ok_or("Select a configured VPN port")?;
            if !configs.iter().any(|c| c.port == port) {
                return Err("VPN relay does not exist".into());
            }
            configs.retain(|c| c.port != port);
            save(&configs)?;
            relays.remove(&port);
            firewall(port, false)?;
        }
        _ => return Err("Unsupported VPN action".into()),
    }
    Ok(
        json!({"relays":configs.iter().map(|c|json!({"name":c.name,"target":c.target.to_string(),"port":c.port,"host":"10.8.0.1","authentication":"unchanged","listening":relays.contains_key(&c.port)})).collect::<Vec<_>>(),"interface":"wg0","host":"10.8.0.1","wireguard_present":std::path::Path::new("/sys/class/net/wg0").exists()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_a_rule_never_passes_force() {
        // `ufw --force allow …` is rejected with "ERROR: Invalid syntax", so an
        // add must not be prefixed the way a delete is.
        let args = ufw_rule_args("4001", true);
        assert_eq!(args.first(), Some(&"allow"));
        assert!(!args.contains(&"--force"));
        assert!(args.contains(&"4001"));
        assert!(args.contains(&"ts-vpn-app"));
    }

    #[test]
    fn deleting_a_rule_forces_and_names_the_verb() {
        let args = ufw_rule_args("4001", false);
        assert_eq!(&args[..3], ["--force", "delete", "allow"]);
        assert!(args.contains(&"4001"));
    }
    #[test]
    fn relay_removal_closes_listener_and_active_connections_without_changing_bytes() {
        // The port is taken by binding port 0 and dropping the listener, so
        // another test thread can claim it in the gap before the relay binds.
        // That is a property of the fixture, not of the relay, so a claimed port
        // retries with a fresh one instead of failing the suite (2026-12-09).
        for _ in 0..8 {
            if try_relay_removal() {
                return;
            }
        }
        panic!("could not take a free port for the relay fixture");
    }

    fn try_relay_removal() -> bool {
        let backend = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = backend.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = backend.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut bytes = [0; 4];
            stream.read_exact(&mut bytes).unwrap();
            assert_eq!(&bytes, b"test");
            stream.write_all(b"okay").unwrap();
            let mut rest = [0];
            assert_eq!(stream.read(&mut rest).unwrap(), 0);
        });
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = free.local_addr().unwrap();
        drop(free);
        let relay = match start(
            Config {
                name: "Fixture".into(),
                target,
                port: address.port(),
            },
            address,
            None,
        ) {
            Ok(relay) => relay,
            Err(_) => {
                // Someone else took the port between the probe and the bind.
                let _ = server.join();
                return false;
            }
        };
        let Ok(mut client) = TcpStream::connect(address) else {
            let _ = server.join();
            return false;
        };
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        client.write_all(b"test").unwrap();
        let mut bytes = [0; 4];
        client.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"okay");
        drop(relay);
        let mut rest = [0];
        assert_eq!(client.read(&mut rest).unwrap(), 0);
        assert!(TcpStream::connect(address).is_err());
        server.join().unwrap();
        true
    }
    #[test]
    fn privileged_and_existing_bridge_ports_are_reserved() {
        for (target, port) in [
            ("127.0.0.1:8080", 22),
            ("127.0.0.1:4097", 9000),
            ("127.0.0.1:8080", 8765),
            ("0.0.0.0:8080", 9000),
        ] {
            assert!(validate(&Config {
                name: "Fixture".into(),
                target: target.parse().unwrap(),
                port
            })
            .is_err());
        }
        assert!(validate(&Config {
            name: "Fixture".into(),
            target: "127.0.0.1:8080".parse().unwrap(),
            port: 18080
        })
        .is_ok());
    }
}
