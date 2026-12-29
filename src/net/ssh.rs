//! Single source of truth for how a `ServerConfig` turns into an SSH connection.
//! Everything that opens a connection goes through `connect` — do not hand-roll
//! another one somewhere else.

use crate::known_hosts::KnownHosts;
use crate::proxy;
use crate::types::{AuthType, ServerConfig};
use russh::client::{self, KeyboardInteractiveAuthResponse};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key, HashAlg};
use russh::MethodKind;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::time::timeout;

const READY_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// Credentials were rejected — the UI offers a password retry.
    Auth,
    /// The host key was rejected or unverified — retrying with a password will not help.
    HostKey,
    Other,
}

#[derive(Clone, Debug)]
pub struct SshError {
    pub kind: ErrorKind,
    pub message: String,
    /// Local proxy the failed attempt went through, if any.
    pub proxy: Option<String>,
    /// The network did not carry the connection there — trying again later may help.
    pub unreachable: bool,
}

impl SshError {
    fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        SshError { kind, message: message.into(), proxy: None, unreachable: false }
    }

    fn unreachable(message: impl Into<String>) -> Self {
        SshError { unreachable: true, ..SshError::new(ErrorKind::Other, message) }
    }
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SshError {}

pub fn expand_home(p: &str) -> PathBuf {
    if p == "~" {
        return home_dir();
    }
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    PathBuf::from(p)
}

pub fn home_dir() -> PathBuf {
    directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()).unwrap_or_default()
}

pub struct ClientHandler {
    hosts: Arc<KnownHosts>,
    host: String,
    port: u16,
    rejected: Arc<AtomicBool>,
    question: Arc<Question>,
}

/// Whether the user is being asked about the host key. That takes as long as it takes,
/// and must not count towards the time a server has to answer.
#[derive(Default)]
struct Question {
    open: AtomicBool,
    just_answered: AtomicBool,
}

impl client::Handler for ClientHandler {
    type Error = anyhow::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        // Same format OpenSSH prints: SHA256:<base64 without padding>
        let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        let asked = Instant::now();
        self.question.open.store(true, Ordering::SeqCst);
        let trusted = self.hosts.verify(&self.host, self.port, &fingerprint).await;
        // A key that is already known answers itself, and earns no extra time
        self.question.just_answered.store(asked.elapsed() > Duration::from_millis(500), Ordering::SeqCst);
        self.question.open.store(false, Ordering::SeqCst);
        if !trusted {
            self.rejected.store(true, Ordering::SeqCst);
        }
        Ok(trusted)
    }
}

pub struct Connection {
    pub handle: client::Handle<ClientHandler>,
    /// Proxy the connection went through, or None when it went directly.
    pub proxy: Option<String>,
}

impl Connection {
    pub async fn close(&self) {
        let _ = self.handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
    }
}

fn client_config() -> Arc<client::Config> {
    Arc::new(client::Config {
        keepalive_interval: Some(Duration::from_secs(20)),
        keepalive_max: 3,
        nodelay: true,
        ..Default::default()
    })
}

/// Connects a fresh client, through the local proxy when one is running.
/// Fails if the proxy, the handshake or auth fails.
pub async fn connect(server: &ServerConfig, hosts: Arc<KnownHosts>) -> Result<Connection, SshError> {
    let route = proxy::open_route(&server.host, server.port, server.no_proxy)
        .await
        .map_err(|e| SshError { proxy: Some(proxy::label()), ..SshError::new(ErrorKind::Other, format!("{e:#}")) })?;
    let via = route.proxy.clone();

    let result = handshake(server, hosts, route).await;
    result.map_err(|mut e| {
        if let Some(p) = &via {
            e.message.push_str(&format!(" (via proxy {p})"));
            e.proxy = via.clone();
        }
        e
    })
}

async fn handshake(server: &ServerConfig, hosts: Arc<KnownHosts>, route: proxy::Route) -> Result<Connection, SshError> {
    let rejected = Arc::new(AtomicBool::new(false));
    let question = Arc::new(Question::default());
    let handler = ClientHandler {
        hosts,
        host: server.host.clone(),
        port: server.port,
        rejected: rejected.clone(),
        question: question.clone(),
    };

    let connecting = async {
        match route.stream {
            Some(stream) => client::connect_stream(client_config(), stream, handler).await,
            None => {
                let socket = tokio::net::TcpStream::connect((server.host.as_str(), server.port))
                    .await
                    .map_err(anyhow::Error::from)?;
                let _ = socket.set_nodelay(true);
                client::connect_stream(client_config(), socket, handler).await
            }
        }
    };

    tokio::pin!(connecting);
    let outcome = loop {
        match timeout(READY_TIMEOUT, &mut connecting).await {
            Err(_) if question.open.load(Ordering::SeqCst) || question.just_answered.swap(false, Ordering::SeqCst) => {}
            other => break other,
        }
    };
    let mut handle = match outcome {
        Err(_) => return Err(SshError::unreachable("Timed out while waiting for handshake")),
        Ok(Err(e)) => {
            return Err(if rejected.load(Ordering::SeqCst) {
                SshError::new(ErrorKind::HostKey, "Host key verification failed")
            } else if is_network_error(&e) {
                SshError::unreachable(describe(&e))
            } else {
                SshError::new(ErrorKind::Other, describe(&e))
            });
        }
        Ok(Ok(h)) => h,
    };

    authenticate(&mut handle, server).await?;
    Ok(Connection { handle, proxy: route.proxy })
}

/// russh wraps most failures in `anyhow` here; flatten the chain into one line.
fn describe(err: &anyhow::Error) -> String {
    format!("{err:#}")
}

/// The connection broke or was never made, as opposed to two sides that do not agree.
fn is_network_error(err: &anyhow::Error) -> bool {
    err.is::<std::io::Error>() || err.downcast_ref::<russh::Error>().is_some_and(link_broke)
}

fn link_broke(err: &russh::Error) -> bool {
    use russh::Error::*;
    matches!(err, IO(_) | HUP | Disconnect | ConnectionTimeout | KeepaliveTimeout | SendError | RecvError)
}

/// A failure while logging in that is not an answer about the credentials.
fn wire(err: russh::Error) -> SshError {
    SshError { unreachable: link_broke(&err), ..SshError::new(ErrorKind::Other, err.to_string()) }
}

fn auth_failed(what: &str) -> SshError {
    SshError::new(ErrorKind::Auth, format!("Authentication failed ({what})"))
}

async fn authenticate(handle: &mut client::Handle<ClientHandler>, server: &ServerConfig) -> Result<(), SshError> {
    let user = server.username.clone();

    match server.auth_type {
        AuthType::Password if server.password.as_deref().is_some_and(|p| !p.is_empty()) => {
            let password = server.password.clone().unwrap();
            let result = handle.authenticate_password(&user, &password).await.map_err(wire)?;
            if result.success() {
                return Ok(());
            }
            // Some servers only offer keyboard-interactive for password logins.
            let offers_ki = match &result {
                russh::client::AuthResult::Failure { remaining_methods, .. } => {
                    remaining_methods.iter().any(|m| *m == MethodKind::KeyboardInteractive)
                }
                _ => false,
            };
            if offers_ki && keyboard_interactive(handle, &user, &password).await? {
                return Ok(());
            }
            Err(auth_failed("password rejected"))
        }
        AuthType::Key if server.private_key_path.as_deref().is_some_and(|p| !p.is_empty()) => {
            let path = expand_home(server.private_key_path.as_deref().unwrap());
            let passphrase = server.passphrase.clone().filter(|p| !p.is_empty());
            let key = load_secret_key(&path, passphrase.as_deref()).map_err(|e| {
                let msg = e.to_string();
                let lower = msg.to_lowercase();
                if lower.contains("passphrase") || lower.contains("encrypted") || lower.contains("decrypt") {
                    SshError::new(ErrorKind::Auth, format!("Could not unlock the private key {}: {msg}", path.display()))
                } else {
                    SshError::new(ErrorKind::Other, format!("Could not read the private key {}: {msg}", path.display()))
                }
            })?;
            let hash = handle.best_supported_rsa_hash().await.map_err(wire)?.flatten();
            let result = handle
                .authenticate_publickey(&user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await
                .map_err(wire)?;
            if result.success() { Ok(()) } else { Err(auth_failed("publickey rejected")) }
        }
        _ => Err(auth_failed("no credentials saved for this server")),
    }
}

async fn keyboard_interactive(
    handle: &mut client::Handle<ClientHandler>,
    user: &str,
    password: &str,
) -> Result<bool, SshError> {
    let mut reply = handle.authenticate_keyboard_interactive_start(user, None).await.map_err(wire)?;
    // A server may ask a few times (password, then a confirmation); answer each
    // prompt with the password, but do not loop forever on one that never accepts.
    for _ in 0..4 {
        match reply {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let answers = prompts.iter().map(|_| password.to_string()).collect();
                reply = handle.authenticate_keyboard_interactive_respond(answers).await.map_err(wire)?;
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_is_expanded() {
        assert_eq!(expand_home("/etc/key"), PathBuf::from("/etc/key"));
        assert!(expand_home("~/.ssh/id_ed25519").ends_with(".ssh/id_ed25519"));
        assert!(!expand_home("~/x").to_string_lossy().starts_with('~'));
    }
}
