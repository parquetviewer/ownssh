//! Every SSH connection goes out through a local SOCKS5 proxy when one is
//! listening, and directly otherwise. "Listening" is decided per connection by
//! simply trying the port, so starting or stopping the proxy takes effect on
//! the next connect without a restart.
//!
//! Only a closed port means "no proxy". Once something accepted the connection,
//! a failure there is reported as is rather than quietly retried directly — a
//! user who runs a proxy usually does so because the direct route is not one
//! they want taken.

use anyhow::{Context, Result, anyhow, bail};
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

/// A username and password for the proxy (RFC 1929), when it asks for one.
pub type Auth = Option<(String, String)>;

async fn socks_connect(sock: &mut TcpStream, host: &str, port: u16, auth: &Auth) -> Result<()> {
    // "No authentication", and username/password too when there is one to give
    match auth {
        Some(_) => sock.write_all(&[0x05, 0x02, 0x00, 0x02]).await?,
        None => sock.write_all(&[0x05, 0x01, 0x00]).await?,
    }

    let mut greeting = [0u8; 2];
    sock.read_exact(&mut greeting).await.map_err(|_| anyhow!("proxy closed the connection"))?;
    match (greeting, auth) {
        ([0x05, 0x00], _) => {}
        ([0x05, 0x02], Some((user, pass))) => {
            if user.len() > 255 || pass.len() > 255 {
                bail!("the proxy username or password is too long");
            }
            let mut login = vec![0x01, user.len() as u8];
            login.extend(user.as_bytes());
            login.push(pass.len() as u8);
            login.extend(pass.as_bytes());
            sock.write_all(&login).await?;
            let mut reply = [0u8; 2];
            sock.read_exact(&mut reply).await.map_err(|_| anyhow!("proxy closed the connection"))?;
            if reply[1] != 0x00 {
                bail!("the proxy did not accept the username or password");
            }
        }
        ([0x05, _], None) => bail!("the proxy asks for a username and password — set them in Settings"),
        ([0x05, _], Some(_)) => bail!("the proxy accepts none of the ways to log in that OwnSSH knows"),
        _ => bail!("not a SOCKS5 proxy"),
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

/// An SSH server anyone can reach: it greets every connection with its version,
/// so getting that greeting back proves the whole path through the proxy works —
/// port 22 included, which some networks and proxies let through and some do not.
pub const TRY_HOST: &str = "github.com";
pub const TRY_PORT: u16 = 22;

/// Connects to [`TRY_HOST`] through the proxy, as an SSH connection would, and
/// waits for its greeting. Returns how long that took.
pub async fn try_through(s: &ProxySettings) -> Result<Duration> {
    let started = std::time::Instant::now();
    let addr = s.address();
    let Some(mut sock) = reach_proxy(&addr).await else {
        bail!("Nothing is listening on {addr}");
    };
    match timeout(HANDSHAKE_TIMEOUT, socks_connect(&mut sock, TRY_HOST, TRY_PORT, &s.auth())).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => bail!("The proxy did not connect to {TRY_HOST}: {e}"),
        Err(_) => bail!("The proxy did not connect to {TRY_HOST} in time"),
    }
    let mut greeting = [0u8; 4];
    match timeout(HANDSHAKE_TIMEOUT, sock.read_exact(&mut greeting)).await {
        Ok(Ok(_)) if &greeting == b"SSH-" => Ok(started.elapsed()),
        Ok(Ok(_)) => bail!("Something answered for {TRY_HOST}, but not an SSH server"),
        Ok(Err(_)) => bail!("The connection to {TRY_HOST} was closed by the proxy"),
        Err(_) => bail!("{TRY_HOST} did not answer through the proxy"),
    }
}

/// Answers a plain request with the address it came from, and nothing else.
pub const IP_HOST: &str = "api.ipify.org";
const IP_PORT: u16 = 80;

/// The address the rest of the internet sees behind the proxy. Asked for only
/// when the user wants to see it: it tells a third party that the proxy is in use.
pub async fn exit_ip(s: &ProxySettings) -> Result<IpAddr> {
    let addr = s.address();
    let Some(mut sock) = reach_proxy(&addr).await else {
        bail!("Nothing is listening on {addr}");
    };
    let ask = async {
        socks_connect(&mut sock, IP_HOST, IP_PORT, &s.auth()).await?;
        // HTTP/1.0, so the answer comes in one piece and the connection closes after it
        sock.write_all(format!("GET / HTTP/1.0\r\nHost: {IP_HOST}\r\n\r\n").as_bytes()).await?;
        let mut answer = Vec::new();
        (&mut sock).take(4096).read_to_end(&mut answer).await?;
        anyhow::Ok(answer)
    };
    let answer = match timeout(HANDSHAKE_TIMEOUT, ask).await {
        Ok(Ok(a)) => a,
        Ok(Err(e)) => bail!("Could not ask {IP_HOST} through the proxy: {e}"),
        Err(_) => bail!("{IP_HOST} did not answer through the proxy"),
    };
    parse_ip_answer(&answer).with_context(|| format!("{IP_HOST} did not answer with an address"))
}

fn parse_ip_answer(answer: &[u8]) -> Option<IpAddr> {
    let text = std::str::from_utf8(answer).ok()?;
    let (head, body) = text.split_once("\r\n\r\n")?;
    let ok = head.lines().next()?.split(' ').nth(1) == Some("200");
    ok.then(|| body.trim().parse().ok()).flatten()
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

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProxySettings {
    pub mode: ProxyMode,
    pub host: String,
    pub port: u16,
    /// For a proxy that asks for a login; empty for one that does not.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    /// Kept in the OS credential store, never in the settings file.
    #[serde(skip)]
    pub password: String,
}

impl std::fmt::Debug for ProxySettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxySettings")
            .field("mode", &self.mode)
            .field("address", &self.address())
            .field("username", &self.username)
            .field("password", &if self.password.is_empty() { "" } else { "…" })
            .finish()
    }
}

impl Default for ProxySettings {
    fn default() -> Self {
        ProxySettings {
            mode: ProxyMode::Auto,
            host: DEFAULT_PROXY_HOST.into(),
            port: DEFAULT_PROXY_PORT,
            username: String::new(),
            password: String::new(),
        }
    }
}

impl ProxySettings {
    pub fn address(&self) -> String {
        format!("{}:{}", self.host.trim(), self.port)
    }

    /// The login to offer the proxy, if a username is set.
    pub fn auth(&self) -> Auth {
        let user = self.username.trim();
        (!user.is_empty()).then(|| (user.to_string(), self.password.clone()))
    }

    fn file(dir: &std::path::Path) -> std::path::PathBuf {
        dir.join("settings.json")
    }

    /// Where the password is kept: the OS credential store, one entry per data folder.
    fn password_entry(dir: &std::path::Path) -> Option<keyring::Entry> {
        let profile = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        keyring::Entry::new("OwnSSH", &format!("proxy-password:{profile}")).ok()
    }

    pub fn load(dir: &std::path::Path) -> ProxySettings {
        #[derive(serde::Deserialize, Default)]
        struct File {
            proxy: Option<ProxySettings>,
        }
        let mut s: ProxySettings = std::fs::read(Self::file(dir))
            .ok()
            .and_then(|b| serde_json::from_slice::<File>(&b).ok())
            .and_then(|f| f.proxy)
            .unwrap_or_default();
        if !s.username.trim().is_empty() {
            match Self::password_entry(dir).map(|e| e.get_password()) {
                Some(Ok(p)) => s.password = p,
                Some(Err(keyring::Error::NoEntry)) | None => {}
                Some(Err(e)) => crate::log_warn!("cannot read the proxy password: {e}"),
            }
        }
        s
    }

    pub fn save(&self, dir: &std::path::Path) -> std::io::Result<()> {
        let json = serde_json::json!({ "proxy": self });
        crate::durable::write_file_durable(&Self::file(dir), serde_json::to_string_pretty(&json)?.as_bytes())?;
        let Some(entry) = Self::password_entry(dir) else {
            return if self.password.is_empty() { Ok(()) } else { Err(std::io::Error::other("the OS credential store is unavailable")) };
        };
        if self.username.trim().is_empty() || self.password.is_empty() {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(std::io::Error::other(format!("cannot remove the proxy password: {e}"))),
            }
        } else {
            entry.set_password(&self.password).map_err(|e| std::io::Error::other(format!("cannot keep the proxy password: {e}")))
        }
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

/// Decides how to reach host:port and, for the proxy, opens the tunnel. `direct`:
/// the server is set to never use the proxy.
pub async fn open_route(host: &str, port: u16, direct: bool) -> Result<Route> {
    let s = settings();
    if direct || s.mode == ProxyMode::Off {
        return Ok(Route { stream: None, proxy: None });
    }
    open_route_auth(&s.address(), &s.address(), host, port, &s.auth()).await
}

pub async fn open_route_via(proxy_addr: &str, label: &str, host: &str, port: u16) -> Result<Route> {
    open_route_auth(proxy_addr, label, host, port, &None).await
}

async fn open_route_auth(proxy_addr: &str, label: &str, host: &str, port: u16, auth: &Auth) -> Result<Route> {
    if is_loopback(host) {
        return Ok(Route { stream: None, proxy: None });
    }

    let Some(mut sock) = reach_proxy(proxy_addr).await else {
        return Ok(Route { stream: None, proxy: None });
    };

    match timeout(HANDSHAKE_TIMEOUT, socks_connect(&mut sock, host, port, auth)).await {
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
        let s = ProxySettings { mode: ProxyMode::Off, host: "10.0.0.2".into(), port: 1080, ..Default::default() };
        s.save(dir.path()).unwrap();
        assert_eq!(ProxySettings::load(dir.path()), s);
    }

    #[tokio::test]
    async fn off_means_direct_even_if_something_listens() {
        // Serialised with other tests that touch the global through a unique port
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let s = ProxySettings { mode: ProxyMode::Off, host: "127.0.0.1".into(), port, ..Default::default() };
        assert!(is_listening(&s).await);
        set_settings(s);
        let route = open_route("example.com", 22, false).await.unwrap();
        assert!(route.stream.is_none() && route.proxy.is_none());
        set_settings(ProxySettings::default());
    }

    /// Needs the real local proxy: `cargo test -- --ignored real_proxy`.
    #[tokio::test]
    #[ignore]
    async fn real_proxy_carries_an_ssh_handshake() {
        set_settings(ProxySettings::default());
        let mut route = open_route("github.com", 22, false).await.expect("route");
        assert!(route.proxy.is_some(), "nothing is listening on the proxy port");
        let mut banner = [0u8; 8];
        route.stream.as_mut().unwrap().read_exact(&mut banner).await.unwrap();
        assert_eq!(&banner[..4], b"SSH-");
    }
}

#[cfg(test)]
mod try_tests {
    use super::*;

    #[tokio::test]
    async fn trying_with_nothing_listening_says_so() {
        let s = ProxySettings { mode: ProxyMode::Auto, host: "127.0.0.1".into(), port: 1, ..Default::default() };
        let err = try_through(&s).await.unwrap_err().to_string();
        assert!(err.contains("Nothing is listening on 127.0.0.1:1"), "{err}");
    }

    /// Needs the real local proxy: `cargo test -- --ignored real_proxy`.
    #[test]
    fn only_a_bare_address_counts_as_the_exit_ip() {
        let ip = |s: &str| parse_ip_answer(s.as_bytes()).map(|ip| ip.to_string());
        assert_eq!(ip("HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n203.0.113.7").as_deref(), Some("203.0.113.7"));
        assert_eq!(ip("HTTP/1.1 200 OK\r\n\r\n2001:db8::7\n").as_deref(), Some("2001:db8::7"));
        assert_eq!(ip("HTTP/1.1 503 Busy\r\n\r\n203.0.113.7"), None);
        assert_eq!(ip("HTTP/1.1 200 OK\r\n\r\n<html>Sign in to this network</html>"), None);
        assert_eq!(ip(""), None);
    }

    #[tokio::test]
    #[ignore]
    async fn real_proxy_has_an_exit_ip() {
        // Says only that there is one: the address itself is the user's business
        exit_ip(&ProxySettings::default()).await.expect("an address through the proxy");
    }

    #[tokio::test]
    #[ignore]
    async fn real_proxy_passes_the_settings_test() {
        let took = try_through(&ProxySettings::default()).await.expect("through the proxy");
        eprintln!("{TRY_HOST} answered in {} ms", took.as_millis());
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;
    use tokio::net::TcpListener;

    /// A SOCKS5 proxy that wants user "u" with password "p", then connects anything.
    async fn proxy_with_login() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut head = [0u8; 2];
                    s.read_exact(&mut head).await.unwrap();
                    let mut methods = vec![0u8; head[1] as usize];
                    s.read_exact(&mut methods).await.unwrap();
                    if !methods.contains(&2) {
                        s.write_all(&[5, 0xFF]).await.unwrap();
                        return;
                    }
                    s.write_all(&[5, 2]).await.unwrap();
                    let mut v = [0u8; 2];
                    s.read_exact(&mut v).await.unwrap();
                    let mut user = vec![0u8; v[1] as usize];
                    s.read_exact(&mut user).await.unwrap();
                    let plen = s.read_u8().await.unwrap();
                    let mut pass = vec![0u8; plen as usize];
                    s.read_exact(&mut pass).await.unwrap();
                    let ok = user == b"u" && pass == b"p";
                    s.write_all(&[1, if ok { 0 } else { 1 }]).await.unwrap();
                    if !ok {
                        return;
                    }
                    let mut req = [0u8; 4];
                    s.read_exact(&mut req).await.unwrap();
                    let len = s.read_u8().await.unwrap();
                    let mut rest = vec![0u8; len as usize + 2];
                    s.read_exact(&mut rest).await.unwrap();
                    s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
                });
            }
        });
        addr
    }

    #[tokio::test]
    async fn a_proxy_that_asks_for_a_login_gets_one() {
        let addr = proxy_with_login().await;
        let login = |u: &str, p: &str| Some((u.to_string(), p.to_string()));
        let route = open_route_auth(&addr, "mock", "example.com", 22, &login("u", "p")).await.unwrap();
        assert!(route.stream.is_some());

        let err = open_route_auth(&addr, "mock", "example.com", 22, &login("u", "wrong")).await.err().unwrap().to_string();
        assert!(err.contains("did not accept the username or password"), "{err}");

        let err = open_route_auth(&addr, "mock", "example.com", 22, &None).await.err().unwrap().to_string();
        assert!(err.contains("asks for a username and password"), "{err}");
    }

    #[test]
    fn the_password_is_not_written_to_the_settings_file() {
        let s = ProxySettings { username: "u".into(), password: "secret".into(), ..Default::default() };
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"username\":\"u\"") && !json.contains("secret"), "{json}");
        assert!(!format!("{s:?}").contains("secret"));
    }
}
