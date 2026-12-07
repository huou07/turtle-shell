//! VPN-only relays; the HTTP server itself stays unprivileged on loopback.
use std::{
    io,
    net::{TcpListener, TcpStream},
    time::Duration,
};
pub fn run() {
    crate::vpn_apps::restore();
    let config = std::env::var("TS_PRIVATE_SERVICES").unwrap_or_else(|_| {
        crate::paths::app_config()
            .join("private-services.json")
            .to_string_lossy()
            .into_owned()
    });
    let bytes = std::fs::read(config)
        .unwrap_or_else(|_| include_bytes!("../../../deploy/private-services.json").to_vec());
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => return,
    };
    let local = std::env::var("OPENCODE_LOCAL_FORWARD_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p >= 1024)
        .unwrap_or(4096);
    native_listener("127.0.0.1".into(), local, 4097, false);
    if let Ok(interface) = std::env::var("LAN_DSH_INTERFACE") {
        if !interface.is_empty()
            && interface.len() <= 15
            && interface
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            if let Ok(output) = std::process::Command::new("/usr/sbin/ip")
                .args(["-j", "-4", "address", "show", "dev", &interface])
                .output()
            {
                if let Ok(rows) = serde_json::from_slice::<serde_json::Value>(&output.stdout) {
                    for address in rows
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|r| r["addr_info"].as_array().into_iter().flatten())
                        .filter_map(|r| r["local"].as_str())
                        .take(16)
                    {
                        if address.parse::<std::net::Ipv4Addr>().is_ok() {
                            native_listener(address.to_string(), 14096, 4097, false);
                            // Same bridge as the tunnel listener: this port faces
                            // the LAN, and DSH fences on the authority either way.
                            authority_listener(address.to_string(), 3080, 3080, true);
                        }
                    }
                }
            }
        }
    }
    for service in value["services"].as_array().into_iter().flatten() {
        let Some(port) = port_field(service, "wireguard_port") else {
            continue;
        };
        let Some(backend) = port_field(service, "backend_port") else {
            continue;
        };
        if !relayed(service) {
            continue;
        }
        if service["id"] == "opencode-web" {
            native_listener("10.8.0.1".into(), port, 4097, false);
            continue;
        }
        if service["id"] == "dsh" {
            // DSH compares `Origin` to `Host` and refuses both unless they name
            // the authority it was launched for, so a raw byte pump leaves the
            // page loaded and every RPC refused. The bridge presents the
            // loopback authority and forwards the browser's cookie untouched.
            // The landing hand-off stays on: a browser opening the bare tunnel
            // address has no token and no cookie, and forwarding that request
            // would only return the backend's own 401.
            authority_listener("10.8.0.1".into(), port, backend, true);
            continue;
        }
        std::thread::spawn(move || loop {
            // Bind the tunnel ADDRESS, not the interface device. The kernel
            // pins SO_BINDTODEVICE to the interface index, and wg-easy
            // recreates wg0 on every restart, which changes that index and
            // leaves the listener bound to a device that no longer exists:
            // packets are then dropped with no log line. 10.8.0.1 only ever
            // exists on wg0, so an address bind is already tunnel-only and
            // survives the interface being recreated.
            match TcpListener::bind(("10.8.0.1", port)) {
                Ok(listener) => {
                    for client in listener.incoming().flatten() {
                        crate::bounded_spawn(move || {
                            // `backend` is a checked port from the deployment file,
                            // so this parses; a malformed one closes the client
                            // instead of panicking inside a relay thread.
                            let Ok(address) = format!("127.0.0.1:{backend}").parse() else {
                                return;
                            };
                            if let Ok(target) =
                                TcpStream::connect_timeout(&address, Duration::from_secs(5))
                            {
                                let _ = target.set_write_timeout(Some(Duration::from_secs(180)));
                                let _ = client.set_write_timeout(Some(Duration::from_secs(180)));
                                let _ = target.set_read_timeout(Some(Duration::from_secs(180)));
                                let _ = client.set_read_timeout(Some(Duration::from_secs(180)));
                                if let (Ok(mut a), Ok(mut b)) =
                                    (client.try_clone(), target.try_clone())
                                {
                                    std::thread::spawn(move || {
                                        let _ = io::copy(&mut a, &mut b);
                                        let _ = b.shutdown(std::net::Shutdown::Write);
                                    });
                                    let (mut client, mut target) = (client, target);
                                    let _ = io::copy(&mut target, &mut client);
                                    let _ = client.shutdown(std::net::Shutdown::Write);
                                }
                            }
                        });
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_secs(2)),
            }
        });
    }
}

/// `relay: false` keeps this service off the tunnel: it must not be bound here
/// either. A service that omits the flag keeps the historical behaviour and is
/// relayed.
fn relayed(service: &serde_json::Value) -> bool {
    service["relay"].as_bool() != Some(false)
}

/// A TCP port from the service list, or `None` when the field is absent or is
/// not a port number.
///
/// The list can be an owner-edited file, so an out-of-range value must be
/// skipped: truncating it with `as u16` would relay a different port than the
/// one written down.
fn port_field(service: &serde_json::Value, key: &str) -> Option<u16> {
    u16::try_from(service[key].as_u64()?).ok()
}

/// A tunnel listener whose bridge presents the backend its own loopback
/// authority, so a backend that fences on `Host`/`Origin` still answers.
fn authority_listener(address: String, port: u16, backend: u16, handoff: bool) {
    std::thread::spawn(move || loop {
        if let Ok(listener) = TcpListener::bind((address.as_str(), port)) {
            let authority = format!("127.0.0.1:{backend}");
            for stream in listener.incoming().flatten() {
                let authority = authority.clone();
                crate::bounded_spawn(move || {
                    crate::native_proxy::bridge(stream, backend, &authority, handoff)
                });
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    });
}

fn native_listener(address: String, port: u16, backend: u16, handoff: bool) {
    std::thread::spawn(move || loop {
        if let Ok(listener) = TcpListener::bind((address.as_str(), port)) {
            for stream in listener.incoming().flatten() {
                crate::bounded_spawn(move || {
                    crate::native_proxy::managed_serve(stream, backend, handoff)
                });
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A port that does not fit a TCP port number is skipped, not truncated
    /// into a different port that would then be relayed.
    #[test]
    fn a_port_outside_the_tcp_range_is_skipped() {
        let service = |port: serde_json::Value| serde_json::json!({ "wireguard_port": port });
        assert_eq!(
            port_field(&service(serde_json::json!(51821)), "wireguard_port"),
            Some(51821)
        );
        assert_eq!(
            port_field(&service(serde_json::json!(65535)), "wireguard_port"),
            Some(65535)
        );
        assert_eq!(
            port_field(&service(serde_json::json!(65536)), "wireguard_port"),
            None
        );
        assert_eq!(
            port_field(&service(serde_json::json!(70000)), "wireguard_port"),
            None
        );
        assert_eq!(
            port_field(&service(serde_json::json!(-1)), "wireguard_port"),
            None
        );
        assert_eq!(
            port_field(&service(serde_json::json!("51821")), "wireguard_port"),
            None
        );
        assert_eq!(
            port_field(&service(serde_json::Value::Null), "backend_port"),
            None
        );
    }

    #[test]
    fn only_explicit_false_disables_a_relay() {
        let service = |value: serde_json::Value| serde_json::json!({ "relay": value });
        assert!(!relayed(&service(serde_json::json!(false))));
        assert!(relayed(&service(serde_json::json!(true))));
        assert!(relayed(&service(serde_json::Value::Null)));
        assert!(relayed(&serde_json::json!({ "id": "legacy" })));
    }
}
