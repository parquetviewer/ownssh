//! Every SSH connection goes out through a local SOCKS5 proxy when one is
//! listening, and directly otherwise. "Listening" is decided per connection by
//! simply trying the port, so starting or stopping the proxy takes effect on
//! the next connect without a restart.
//!
//! Only a closed port means "no proxy". Once something accepted the connection,
//! a failure there is reported as is rather than quietly retried directly — a
//! user who runs a proxy usually does so because the direct route is not one
//! they want taken.

use anyhow::{Result, anyhow, bail};
use std::net::IpAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

pub const DEFAULT_PROXY_HOST: &str = "127.0.0.1";
pub const DEFAULT_PROXY_PORT: u16 = 2081;

const PROBE_TIMEOUT: Duration = Duration::from_millis(1000);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

pub struct Route {
    /// Tunnelled socket to hand to the SSH layer, or None to connect directly.
    pub stream: Option<TcpStream>,
    /// The proxy in use, or None for a direct connection.
    pub proxy: Option<String>,
}

fn socks_error(code: u8) -> String {
    match code {
        1 => "general failure".into(),
        2 => "connection not allowed by ruleset".into(),
        3 => "network unreachable".into(),
        4 => "host unreachable".into(),
        5 => "connection refused".into(),
        6 => "TTL expired".into(),
        7 => "command not supported".into(),
        8 => "address type not supported".into(),
        n => format!("error code {n}"),
    }
}

fn is_loopback(host: &str) -> bool {
    let h = host.trim().to_lowercase();
    h == "localhost" || h == "::1" || h == "[::1]" || h.starts_with("127.")
}

/// SOCKS5 destination address: IPv4/IPv6 literals as such, anything else as a
/// name — sent as is so the proxy resolves it and no DNS lookup leaks out of
/// this machine.
fn encode_address(host: &str) -> Result<Vec<u8>> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    Ok(match bare.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => [&[0x01][..], &ip.octets()].concat(),
        Ok(IpAddr::V6(ip)) => [&[0x04][..], &ip.octets()].concat(),
        Err(_) => {
            let name = bare.as_bytes();
            if name.len() > 255 {
                bail!("Host name too long for SOCKS5: {host}");
            }
            [&[0x03, name.len() as u8][..], name].concat()
        }
    })
}

async fn socks_connect(sock: &mut TcpStream, host: &str, port: u16) -> Result<()> {
    // No authentication offered: a local proxy does not ask for any.
    sock.write_all(&[0x05, 0x01, 0x00]).await?;

    let mut greeting = [0u8; 2];
    sock.read_exact(&mut greeting).await.map_err(|_| anyhow!("proxy closed the connection"))?;
    if greeting != [0x05, 0x00] {
        bail!("not a SOCKS5 proxy, or it requires a password");
    }

    let mut request = vec![0x05, 0x01, 0x00];
    request.extend(encode_address(host)?);
    request.extend(port.to_be_bytes());
    sock.write_all(&request).await?;

    let mut head = [0u8; 4];
    sock.read_exact(&mut head).await.map_err(|_| anyhow!("proxy closed the connection"))?;
    if head[0] != 0x05 {
        bail!("malformed SOCKS5 reply");
    }
    if head[1] != 0x00 {
        bail!("{}", socks_error(head[1]));
    }

    // Exactly the rest of the reply and no more: the SSH server speaks first, so
    // its banner may already be on the wire behind it.
    let rest = match head[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => sock.read_u8().await? as usize + 2,
        _ => bail!("malformed SOCKS5 reply"),
    };
    let mut skip = vec![0u8; rest];
    sock.read_exact(&mut skip).await?;
    Ok(())
}

// ---- Settings ----

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyMode {
    /// Use the proxy when something is listening on it, connect directly otherwise.
    Auto,
    /// Never use a proxy.
    Off,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProxySettings {
    pub mode: ProxyMode,
    pub host: String,
    pub port: u16,
}

impl Default for ProxySettings {
    fn default() -> Self {
        ProxySettings { mode: ProxyMode::Auto, host: DEFAULT_PROXY_HOST.into(), port: DEFAULT_PROXY_PORT }
    }
}

impl ProxySettings {
    pub fn address(&self) -> String {
        format!("{}:{}", self.host.trim(), self.port)
    }

    fn file(dir: &std::path::Path) -> std::path::PathBuf {
        dir.join("settings.json")
    }

    pub fn load(dir: &std::path::Path) -> ProxySettings {
        #[derive(serde::Deserialize, Default)]
        struct File {
            proxy: Option<ProxySettings>,
        }
        std::fs::read(Self::file(dir))
            .ok()
            .and_then(|b| serde_json::from_slice::<File>(&b).ok())
            .and_then(|f| f.proxy)
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &std::path::Path) -> std::io::Result<()> {
        let json = serde_json::json!({ "proxy": self });
        crate::durable::write_file_durable(&Self::file(dir), serde_json::to_string_pretty(&json)?.as_bytes())
    }
}

static SETTINGS: std::sync::RwLock<Option<ProxySettings>> = std::sync::RwLock::new(None);

/// The settings in force; changed at runtime, so the next connection picks them up.
pub fn settings() -> ProxySettings {
    SETTINGS.read().unwrap().clone().unwrap_or_default()
}

pub fn set_settings(s: ProxySettings) {
    *SETTINGS.write().unwrap() = Some(s);
}

/// "127.0.0.1:2081" — how the proxy is named in messages.
pub fn label() -> String {
    settings().address()
}

/// Whether something accepts connections on the proxy address right now.
pub async fn is_listening(s: &ProxySettings) -> bool {
    reach_proxy(&s.address()).await.is_some()
}

/// Opens a TCP connection to the proxy, or None when nothing listens there.
async fn reach_proxy(addr: &str) -> Option<TcpStream> {
    match timeout(PROBE_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(sock)) => Some(sock),
        _ => None,
    }
}

/// Decides how to reach host:port and, for the proxy, opens the tunnel.
pub async fn open_route(host: &str, port: u16) -> Result<Route> {
    let s = settings();
    if s.mode == ProxyMode::Off {
        return Ok(Route { stream: None, proxy: None });
    }
    open_route_via(&s.address(), &s.address(), host, port).await
}

pub async fn open_route_via(proxy_addr: &str, label: &str, host: &str, port: u16) -> Result<Route> {
    if is_loopback(host) {
        return Ok(Route { stream: None, proxy: None });
    }

    let Some(mut sock) = reach_proxy(proxy_addr).await else {
        return Ok(Route { stream: None, proxy: None });
    };

    match timeout(HANDSHAKE_TIMEOUT, socks_connect(&mut sock, host, port)).await {
        Ok(Ok(())) => Ok(Route { stream: Some(sock), proxy: Some(label.to_string()) }),
        Ok(Err(err)) => Err(anyhow!("Proxy {label}: {err} ({host}:{port})")),
        Err(_) => Err(anyhow!("Proxy {label}: timed out ({host}:{port})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// A SOCKS5 server that answers one CONNECT with `status` and records the request.
    async fn mock_proxy(status: u8) -> (String, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let task = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut greet = [0u8; 3];
            s.read_exact(&mut greet).await.unwrap();
            assert_eq!(greet, [5, 1, 0]);
            s.write_all(&[5, 0]).await.unwrap();

            let mut head = [0u8; 4];
            s.read_exact(&mut head).await.unwrap();
            let mut req = head.to_vec();
            let addr_len = match head[3] {
                1 => 4,
                4 => 16,
                _ => {
                    let l = s.read_u8().await.unwrap();
                    req.push(l);
                    l as usize
                }
            };
            let mut rest = vec![0u8; addr_len + 2];
            s.read_exact(&mut rest).await.unwrap();
            req.extend(rest);

            // Reply with a domain-typed bound address, then the SSH banner straight away
            s.write_all(&[5, status, 0, 3, 3, b'a', b'b', b'c', 0, 0]).await.unwrap();
            if status == 0 {
                s.write_all(b"SSH-2.0-test\r\n").await.unwrap();
            }
            req
        });
        (addr, task)
    }

    #[tokio::test]
    async fn names_go_to_the_proxy_unresolved() {
        let (addr, task) = mock_proxy(0).await;
        let mut route = open_route_via(&addr, "mock", "example.com", 2222).await.unwrap();
        assert_eq!(route.proxy.as_deref(), Some("mock"));

        let req = task.await.unwrap();
        assert_eq!(&req[..4], &[5, 1, 0, 3]);
        assert_eq!(req[4] as usize, "example.com".len());
        assert_eq!(&req[5..5 + 11], b"example.com");
        assert_eq!(&req[16..], &2222u16.to_be_bytes());

        // The banner that followed the reply is still there for the SSH layer
        let mut banner = vec![0u8; 14];
        route.stream.as_mut().unwrap().read_exact(&mut banner).await.unwrap();
        assert_eq!(&banner, b"SSH-2.0-test\r\n");
    }

    #[tokio::test]
    async fn ip_literals_are_sent_as_addresses() {
        let (addr, task) = mock_proxy(0).await;
        open_route_via(&addr, "mock", "203.0.113.7", 22).await.unwrap();
        let req = task.await.unwrap();
        assert_eq!(req, [5, 1, 0, 1, 203, 0, 113, 7, 0, 22]);
    }

    #[tokio::test]
    async fn a_refusal_is_reported_not_retried_directly() {
        let (addr, _task) = mock_proxy(5).await;
        let err = open_route_via(&addr, "mock", "example.com", 22).await.err().unwrap();
        assert!(err.to_string().contains("connection refused"), "{err}");
        assert!(err.to_string().contains("Proxy mock"), "{err}");
    }

    #[tokio::test]
    async fn closed_port_means_direct() {
        // Port 1 on loopback: nothing listens
        let route = open_route_via("127.0.0.1:1", "mock", "example.com", 22).await.unwrap();
        assert!(route.stream.is_none() && route.proxy.is_none());
    }

    #[tokio::test]
    async fn loopback_hosts_skip_the_proxy() {
        let (addr, _task) = mock_proxy(0).await;
        let route = open_route_via(&addr, "mock", "localhost", 22).await.unwrap();
        assert!(route.stream.is_none());
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ProxySettings::load(dir.path()), ProxySettings::default());
        assert_eq!(ProxySettings::default().address(), "127.0.0.1:2081");
        let s = ProxySettings { mode: ProxyMode::Off, host: "10.0.0.2".into(), port: 1080 };
        s.save(dir.path()).unwrap();
        assert_eq!(ProxySettings::load(dir.path()), s);
    }

    #[tokio::test]
    async fn off_means_direct_even_if_something_listens() {
        // Serialised with other tests that touch the global through a unique port
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let s = ProxySettings { mode: ProxyMode::Off, host: "127.0.0.1".into(), port };
        assert!(is_listening(&s).await);
        set_settings(s);
        let route = open_route("example.com", 22).await.unwrap();
        assert!(route.stream.is_none() && route.proxy.is_none());
        set_settings(ProxySettings::default());
    }

    /// Needs the real local proxy: `cargo test -- --ignored real_proxy`.
    #[tokio::test]
    #[ignore]
    async fn real_proxy_carries_an_ssh_handshake() {
        set_settings(ProxySettings::default());
        let mut route = open_route("github.com", 22).await.expect("route");
        assert!(route.proxy.is_some(), "nothing is listening on the proxy port");
        let mut banner = [0u8; 8];
        route.stream.as_mut().unwrap().read_exact(&mut banner).await.unwrap();
        assert_eq!(&banner[..4], b"SSH-");
    }
}
