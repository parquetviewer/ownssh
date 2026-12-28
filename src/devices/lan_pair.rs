//! Pairing two devices that sit on the same local network.
//!
//! One device shows a six-digit code and waits; the other finds it, and its
//! user types the code. From that code alone both sides derive a session key
//! (SPAKE2), so someone listening on the network learns nothing, and someone
//! answering in a device's place gets one guess per attempt — three wrong ones
//! end the session. Over that channel the device that showed the code hands
//! over its root key and its servers; the one that typed it switches to that
//! key, merges, and sends its own list back.
//!
//! Nothing here is new machinery for the data itself: the key travels as an
//! ordinary pairing code, taking it over is `Vault::adopt_root_key`, and the
//! lists are merged the way a sync cycle merges them. Running it again is
//! harmless — the same key is a no-op and the merge is idempotent — which is
//! also what makes a pairing that broke off halfway safe to simply repeat.
//!
//! Wire format, joiner speaking first so a stranger gets no reply to garbage:
//!   joiner → host   MAGIC, SPAKE2 message              (clear)
//!   host → joiner   MAGIC, SPAKE2 message              (clear)
//!   joiner → host   Hello                              (sealed)
//!   host → joiner   Offer: pairing code, records       (sealed) — or an empty
//!                   frame: "I could not read you", i.e. the codes differ
//!   joiner → host   Merged: its records after merging  (sealed)
//!   host → joiner   Done                               (sealed)
//! A sealed frame is u32 BE length, then AES-256-GCM under a key derived from
//! the SPAKE2 output for that direction, the nonce being a frame counter.

use crate::crypto::{KEY_SIZE, Key, derive_key};
use crate::pairing::decode_pairing;
use crate::sync_model::Records;
use crate::vault::Vault;
use crate::{log_info, log_warn};
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout};

/// TCP for the pairing itself, UDP for finding the device that waits.
pub const PORT: u16 = 47_822;
pub const CODE_DIGITS: usize = 6;
/// How long a shown code stays valid.
pub const SESSION_TTL: Duration = Duration::from_secs(5 * 60);
pub const MAX_WRONG_CODES: u32 = 3;

const MAGIC: &[u8; 12] = b"OWNSSH-LAN1\0";
const PROBE: &[u8] = b"ownssh-lan-probe-v1";
const SPAKE_MESSAGE: usize = 33;
const ID_JOINER: &[u8] = b"ownssh-lan/joiner";
const ID_HOST: &[u8] = b"ownssh-lan/host";
const FRAME_AAD: &[u8] = b"ownssh-lan/frame-v1";
const MAX_FRAME: usize = 32 * 1024 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
/// Covers the key store and two vault writes on each side.
const TRADE_TIMEOUT: Duration = Duration::from_secs(60);

const WRONG_CODE: &str = "The code does not match the one shown on the other device";

/// macOS keeps this app off the local network until it is allowed under Privacy &
/// Security → Local Network. Connections coming in are not affected, so showing the
/// code here and typing it on the other device works without the permission.
#[derive(Debug, thiserror::Error)]
#[error("macOS does not let OwnSSH connect to other devices on this network")]
pub struct LocalNetworkBlocked;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairReport {
    pub peer_name: String,
    /// Servers in the list after the merge.
    pub servers: usize,
    /// Records that changed on this device.
    pub pulled: usize,
    /// This device switched to the other one's key.
    pub key_adopted: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Message {
    Hello { device_name: String },
    Offer { pairing_code: String, device_name: String, records: Records },
    Merged { records: Records },
    Done,
}

fn live(records: &Records) -> usize {
    records.values().filter(|r| !r.deleted).count()
}

// ------------------------------------------------------------------ the code

fn new_code() -> String {
    format!("{:0width$}", rand::random_range(0..10u32.pow(CODE_DIGITS as u32)), width = CODE_DIGITS)
}

/// The code as a person types it — spaces and dashes are theirs to add.
pub fn normalize_code(input: &str) -> Result<String> {
    let digits: String = input.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    if digits.len() != CODE_DIGITS || !digits.bytes().all(|b| b.is_ascii_digit()) {
        bail!("The code is {CODE_DIGITS} digits");
    }
    Ok(digits)
}

/// "482913" → "482 913", easier to read across two screens.
pub fn display_code(code: &str) -> String {
    let (a, b) = code.split_at(code.len() / 2);
    format!("{a} {b}")
}

// --------------------------------------------------------------- the channel

struct Channel {
    outgoing: Aes256Gcm,
    incoming: Aes256Gcm,
    sent: u64,
    received: u64,
}

fn nonce(counter: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    nonce
}

impl Channel {
    /// One key per direction, so the two counters never meet under the same key.
    fn new(shared: &Key, host: bool) -> Channel {
        let to_joiner = derive_key(shared, "lan-pair/host-to-joiner");
        let to_host = derive_key(shared, "lan-pair/joiner-to-host");
        let (outgoing, incoming) = if host { (to_joiner, to_host) } else { (to_host, to_joiner) };
        Channel {
            outgoing: Aes256Gcm::new_from_slice(&outgoing).expect("32-byte key"),
            incoming: Aes256Gcm::new_from_slice(&incoming).expect("32-byte key"),
            sent: 0,
            received: 0,
        }
    }

    fn seal(&mut self, message: &Message) -> Result<Vec<u8>> {
        let nonce = nonce(self.sent);
        self.sent += 1;
        self.outgoing
            .encrypt(
                &Nonce::try_from(&nonce[..]).expect("12-byte nonce"),
                Payload { msg: &serde_json::to_vec(message)?, aad: FRAME_AAD },
            )
            .map_err(|_| anyhow!("Encryption failed"))
    }

    /// None when the frame was not sealed with our key — the codes differ.
    fn open(&mut self, frame: &[u8]) -> Option<Message> {
        let nonce = nonce(self.received);
        let plaintext = self
            .incoming
            .decrypt(&Nonce::try_from(&nonce[..]).expect("12-byte nonce"), Payload { msg: frame, aad: FRAME_AAD })
            .ok()?;
        self.received += 1;
        serde_json::from_slice(&plaintext).ok()
    }
}

async fn write_frame<S: AsyncWrite + Unpin>(stream: &mut S, body: &[u8]) -> Result<()> {
    stream.write_all(&(body.len() as u32).to_be_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

async fn read_frame<S: AsyncRead + Unpin>(stream: &mut S) -> Result<Vec<u8>> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        bail!("The other device sent more than a server list can be");
    }
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;
    Ok(body)
}

async fn send<S: AsyncWrite + Unpin>(stream: &mut S, channel: &mut Channel, message: &Message) -> Result<()> {
    let frame = channel.seal(message)?;
    write_frame(stream, &frame).await
}

async fn receive<S: AsyncRead + Unpin>(stream: &mut S, channel: &mut Channel) -> Result<Message> {
    let frame = read_frame(stream).await?;
    channel.open(&frame).ok_or_else(|| anyhow!("The other device sent something that could not be read"))
}

async fn write_hello<S: AsyncWrite + Unpin>(stream: &mut S, spake: &[u8]) -> Result<()> {
    stream.write_all(MAGIC).await?;
    stream.write_all(spake).await?;
    stream.flush().await?;
    Ok(())
}

async fn read_hello<S: AsyncRead + Unpin>(stream: &mut S) -> Result<[u8; SPAKE_MESSAGE]> {
    let mut magic = [0u8; MAGIC.len()];
    stream.read_exact(&mut magic).await?;
    if &magic != MAGIC {
        bail!("not an OwnSSH pairing");
    }
    let mut spake = [0u8; SPAKE_MESSAGE];
    stream.read_exact(&mut spake).await?;
    Ok(spake)
}

fn session_key(state: Spake2<Ed25519Group>, theirs: &[u8]) -> Result<Key> {
    let shared = state.finish(theirs).map_err(|e| anyhow!("key exchange failed: {e}"))?;
    <[u8; KEY_SIZE]>::try_from(shared.as_slice()).map_err(|_| anyhow!("key exchange gave a key of the wrong size"))
}

// ------------------------------------------------------- the two conversations

/// The side that typed the code: takes the other device's key, merges its
/// servers in, and gives its own back.
async fn join_exchange<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    code: &str,
    vault: &Vault,
    gate: &Mutex<()>,
) -> Result<PairReport> {
    let (state, mine) =
        Spake2::<Ed25519Group>::start_a(&Password::new(code), &Identity::new(ID_JOINER), &Identity::new(ID_HOST));
    write_hello(stream, &mine).await?;
    let theirs = read_hello(stream).await.context("Nothing at that address is waiting to pair")?;
    let mut channel = Channel::new(&session_key(state, &theirs)?, false);
    send(stream, &mut channel, &Message::Hello { device_name: vault.identity()?.name }).await?;

    // An empty frame is the other side saying it could not read ours; a frame we
    // cannot read means the same from here. Either way the codes differ.
    let frame = read_frame(stream).await.context("The other device closed the connection")?;
    let Some(Message::Offer { pairing_code, device_name, records }) = channel.open(&frame) else {
        bail!("{WRONG_CODE}");
    };
    let key = decode_pairing(&pairing_code)?;

    let _turn = gate.lock().await;
    let adopted = vault.adopt_root_key(&key.srk)?;
    let pulled = vault.merge_peer_records(&records)?;
    let merged = vault.get()?.records;
    let report = PairReport {
        peer_name: device_name,
        servers: live(&merged),
        pulled,
        key_adopted: adopted.replaced_key,
    };

    let confirmed = async {
        send(stream, &mut channel, &Message::Merged { records: merged }).await?;
        match receive(stream, &mut channel).await? {
            Message::Done => Ok(()),
            _ => Err(anyhow!("unexpected reply")),
        }
    };
    if let Err(e) = confirmed.await {
        log_warn!("[lan] paired, but the other device did not confirm the merge: {e:#}");
        bail!(
            "This device now has the key and the servers of {}, but it did not confirm receiving the servers from here. \
             Pair once more to finish.",
            report.peer_name
        );
    }
    Ok(report)
}

/// Up to the point where the peer has proved it knows the code.
/// `Ok(None)`: it finished the key exchange but could not — a wrong code.
async fn host_handshake<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, code: &str) -> Result<Option<(Channel, String)>> {
    let theirs = read_hello(stream).await?;
    let (state, mine) =
        Spake2::<Ed25519Group>::start_b(&Password::new(code), &Identity::new(ID_JOINER), &Identity::new(ID_HOST));
    write_hello(stream, &mine).await?;
    let mut channel = Channel::new(&session_key(state, &theirs)?, true);

    let frame = read_frame(stream).await?;
    match channel.open(&frame) {
        Some(Message::Hello { device_name }) => Ok(Some((channel, device_name))),
        _ => {
            let _ = write_frame(stream, &[]).await;
            Ok(None)
        }
    }
}

/// The side that showed the code, once the peer is known to hold it.
async fn host_trade<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    mut channel: Channel,
    peer_name: String,
    vault: &Vault,
    gate: &Mutex<()>,
) -> Result<PairReport> {
    let _turn = gate.lock().await;
    let offer = Message::Offer {
        pairing_code: vault.pairing_code()?,
        device_name: vault.identity()?.name,
        records: vault.get()?.records,
    };
    send(stream, &mut channel, &offer).await?;

    let Message::Merged { records } = receive(stream, &mut channel).await? else {
        bail!("The other device answered out of turn");
    };
    let pulled = vault.merge_peer_records(&records)?;
    let servers = live(&vault.get()?.records);
    // The merge is already on disk; a lost confirmation only costs the peer a second run
    let _ = send(stream, &mut channel, &Message::Done).await;
    Ok(PairReport { peer_name, servers, pulled, key_adopted: false })
}

// ------------------------------------------------------- the device that waits

/// What the waiting device can tell its user while nothing has paired yet.
#[derive(Default)]
pub struct HostStatus {
    pub wrong_codes: AtomicU32,
}

/// What a waiting device says about itself to whoever asks on the network.
#[derive(Serialize, Deserialize)]
struct Beacon {
    v: u32,
    name: String,
    port: u16,
    #[serde(default)]
    id: String,
    /// Lets two devices that both wait settle which one keeps waiting.
    #[serde(default)]
    servers: usize,
}

/// A code on screen and a port open for whoever types it.
pub struct Host {
    code: String,
    port: u16,
    tcp: std::net::TcpListener,
    /// None when the discovery port is taken: the address has to be typed then.
    udp: Option<std::net::UdpSocket>,
}

impl Host {
    pub fn open() -> Result<Host> {
        if cfg!(test) {
            return Host::bind(Ipv4Addr::LOCALHOST, 0, 0);
        }
        Host::bind(Ipv4Addr::UNSPECIFIED, PORT, PORT)
    }

    /// None when the discovery port was taken.
    pub fn discovery_port(&self) -> Option<u16> {
        self.udp.as_ref().and_then(|s| s.local_addr().ok()).map(|a| a.port())
    }

    /// `open` on every network; tests stay on the loopback, where no firewall asks.
    pub(crate) fn bind(on: Ipv4Addr, tcp_port: u16, udp_port: u16) -> Result<Host> {
        // The usual port lets the other device find us without being told one
        let tcp = std::net::TcpListener::bind((on, tcp_port))
            .or_else(|_| std::net::TcpListener::bind((on, 0)))
            .context("Could not open a port for pairing")?;
        tcp.set_nonblocking(true)?;
        let port = tcp.local_addr()?.port();
        let udp = std::net::UdpSocket::bind((on, udp_port)).ok().filter(|s| s.set_nonblocking(true).is_ok());
        Ok(Host { code: new_code(), port, tcp, udp })
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Waits for the other device, answers discovery meanwhile, and pairs with
    /// the first peer that proves it knows the code.
    pub async fn serve(self, vault: &Vault, gate: &Mutex<()>, status: &HostStatus) -> Result<PairReport> {
        let listener = TcpListener::from_std(self.tcp)?;
        let udp = self.udp.and_then(|s| UdpSocket::from_std(s).ok());
        let identity = vault.identity()?;
        let beacon = serde_json::to_vec(&Beacon {
            v: 1,
            name: identity.name,
            port: self.port,
            id: identity.device_id,
            servers: live(&vault.get()?.records),
        })?;
        let deadline = Instant::now() + SESSION_TTL;
        log_info!("[lan] waiting for a device to pair on port {} (discovery {})", self.port, if udp.is_some() { "on" } else { "off" });

        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => bail!("No device entered the code in time"),
                from = next_probe(&udp) => {
                    if let (Some(from), Some(udp)) = (from, &udp) {
                        let _ = udp.send_to(&beacon, from).await;
                    }
                }
                accepted = listener.accept() => {
                    let Ok((mut stream, peer)) = accepted else { continue };
                    let _ = stream.set_nodelay(true);
                    match timeout(HANDSHAKE_TIMEOUT, host_handshake(&mut stream, &self.code)).await {
                        Ok(Ok(Some((channel, peer_name)))) => {
                            log_info!("[lan] {peer_name:?} at {peer} entered the code");
                            let report = timeout(TRADE_TIMEOUT, host_trade(&mut stream, channel, peer_name, vault, gate))
                                .await
                                .map_err(|_| anyhow!("The other device stopped answering"))?
                                .context("Pairing broke off; nothing on this device was changed. Pair once more")?;
                            log_info!("[lan] paired with {:?}: {} servers, {} changed here", report.peer_name, report.servers, report.pulled);
                            return Ok(report);
                        }
                        Ok(Ok(None)) => {
                            let wrong = status.wrong_codes.fetch_add(1, Ordering::SeqCst) + 1;
                            log_warn!("[lan] wrong code from {peer} ({wrong}/{MAX_WRONG_CODES})");
                            if wrong >= MAX_WRONG_CODES {
                                bail!("A wrong code was entered {MAX_WRONG_CODES} times, so this code is no longer valid. Show a new one");
                            }
                        }
                        // Not a pairing attempt at all: a port scan, a stalled connection
                        Ok(Err(e)) => log_warn!("[lan] dropped a connection from {peer}: {e:#}"),
                        Err(_) => log_warn!("[lan] dropped a connection from {peer}: it went silent"),
                    }
                }
            }
        }
    }
}

/// Who asked "is anyone waiting to pair?", if that is what arrived.
async fn next_probe(udp: &Option<UdpSocket>) -> Option<SocketAddr> {
    let Some(udp) = udp else { return std::future::pending().await };
    let mut buf = [0u8; 64];
    match udp.recv_from(&mut buf).await {
        Ok((n, from)) if &buf[..n] == PROBE => Some(from),
        Ok(_) => None,
        Err(_) => {
            // Windows reports an unreachable earlier reply here; do not spin on it
            tokio::time::sleep(Duration::from_millis(200)).await;
            None
        }
    }
}

// ------------------------------------------------------ the device that joins

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    pub addr: SocketAddr,
    pub device_id: String,
    pub servers: usize,
}

/// Two devices showing a code at once: the one with fewer servers gives way and
/// asks for the other's code, so the key that stays is the fuller list's. Each
/// side works this out alone and both reach the same answer; equal counts fall
/// back to the device id.
pub fn yields_to(my_servers: usize, my_id: &str, other: &Found) -> bool {
    (other.servers, my_id) > (my_servers, other.device_id.as_str())
}

fn interfaces() -> Vec<if_addrs::Ifv4Addr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback() && i.is_oper_up())
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) => Some(v4),
            _ => None,
        })
        .collect()
}

/// This device's addresses on its networks, for typing into the other one.
pub fn local_addresses() -> Vec<Ipv4Addr> {
    let mut addresses: Vec<Ipv4Addr> = interfaces().into_iter().map(|a| a.ip).filter(|ip| !ip.is_link_local()).collect();
    addresses.sort();
    addresses.dedup();
    addresses
}

/// EHOSTUNREACH on macOS.
const NO_ROUTE_TO_HOST: i32 = 65;
/// A device that is really gone is only reported after the search for it on the
/// network; a refusal by the system comes at once.
const REFUSED_AT_ONCE: Duration = Duration::from_millis(500);

/// Whether a failed connection on macOS was the system's doing: "no route" at once,
/// to an address on a network this device is on.
fn looks_blocked(os_error: Option<i32>, took: Duration, same_network: bool) -> bool {
    os_error == Some(NO_ROUTE_TO_HOST) && took < REFUSED_AT_ONCE && same_network
}

fn in_subnet(ip: Ipv4Addr, own: Ipv4Addr, netmask: Ipv4Addr) -> bool {
    let mask = u32::from(netmask);
    u32::from(ip) & mask == u32::from(own) & mask
}

fn on_own_network(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => interfaces().iter().any(|a| in_subnet(ip, a.ip, a.netmask)),
        IpAddr::V6(_) => false,
    }
}

/// (address to send from, address to send to): every network this device is on.
fn broadcast_routes() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    if cfg!(test) {
        // Tests keep to this machine
        return vec![(Ipv4Addr::LOCALHOST, Ipv4Addr::LOCALHOST)];
    }
    let mut routes = vec![(Ipv4Addr::UNSPECIFIED, Ipv4Addr::BROADCAST)];
    for a in interfaces() {
        let broadcast = a.broadcast.unwrap_or_else(|| Ipv4Addr::from(u32::from(a.ip) | !u32::from(a.netmask)));
        routes.push((a.ip, broadcast));
    }
    routes
}

/// Devices on the local network that are showing a code right now, this one
/// (`own_id`) left out. `port` is `PORT` outside tests.
pub async fn discover(wait: Duration, port: u16, own_id: String) -> Vec<Found> {
    probe(broadcast_routes(), port, wait, &own_id).await
}

async fn probe(routes: Vec<(Ipv4Addr, Ipv4Addr)>, port: u16, wait: Duration, own_id: &str) -> Vec<Found> {
    let deadline = Instant::now() + wait;
    let mut listeners = tokio::task::JoinSet::new();
    for (from, to) in routes {
        listeners.spawn(async move {
            let mut found = Vec::new();
            let Ok(socket) = UdpSocket::bind((from, 0)).await else { return found };
            let _ = socket.set_broadcast(true);
            if socket.send_to(PROBE, (to, port)).await.is_err() {
                return found;
            }
            let mut buf = [0u8; 512];
            while let Ok(Ok((n, peer))) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await {
                if let Ok(beacon) = serde_json::from_slice::<Beacon>(&buf[..n])
                    && beacon.v == 1
                {
                    found.push(Found {
                        name: beacon.name,
                        addr: SocketAddr::new(peer.ip(), beacon.port),
                        device_id: beacon.id,
                        servers: beacon.servers,
                    });
                }
            }
            found
        });
    }

    let mut found: Vec<Found> = Vec::new();
    while let Some(Ok(batch)) = listeners.join_next().await {
        for device in batch {
            // A device on two of our networks answers twice, and a broadcast reaches the sender too
            let seen = |f: &Found| f.addr == device.addr || (!f.device_id.is_empty() && f.device_id == device.device_id);
            if device.device_id != own_id && !found.iter().any(seen) {
                found.push(device);
            }
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name).then(a.addr.cmp(&b.addr)));
    found
}

/// "192.168.1.5", "192.168.1.5:47822" or a host name.
async fn resolve(target: &str) -> Result<SocketAddr> {
    let target = target.trim();
    if target.is_empty() {
        bail!("Choose the other device, or type its address");
    }
    if let Ok(addr) = target.parse::<SocketAddr>() {
        return Ok(addr);
    }
    if let Ok(ip) = target.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, PORT));
    }
    let with_port = if target.contains(':') { target.to_string() } else { format!("{target}:{PORT}") };
    tokio::net::lookup_host(&with_port)
        .await
        .ok()
        .and_then(|mut found| found.next())
        .ok_or_else(|| anyhow!("“{target}” is not an address this device can find"))
}

/// Pairs with the device waiting at `target`, using the code it shows.
pub async fn join(target: &str, code: &str, vault: &Vault, gate: &Mutex<()>) -> Result<PairReport> {
    let code = normalize_code(code)?;
    let addr = resolve(target).await?;
    let unreachable = || {
        anyhow!(
            "Could not reach {addr}. Both devices have to be on the same network, the code still on screen there, \
             and the firewall on that device has to let OwnSSH accept connections"
        )
    };
    let started = Instant::now();
    let mut stream = match timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => {
            log_warn!("[lan] connecting to {addr} failed: {e}");
            if cfg!(target_os = "macos") && looks_blocked(e.raw_os_error(), started.elapsed(), on_own_network(addr.ip())) {
                return Err(LocalNetworkBlocked.into());
            }
            return Err(unreachable());
        }
        Err(_) => return Err(unreachable()),
    };
    let _ = stream.set_nodelay(true);

    let report = timeout(HANDSHAKE_TIMEOUT + TRADE_TIMEOUT, join_exchange(&mut stream, &code, vault, gate))
        .await
        .map_err(|_| anyhow!("The other device stopped answering"))??;
    log_info!(
        "[lan] paired with {:?}: {} servers, {} changed here, key {}",
        report.peer_name,
        report.servers,
        report.pulled,
        if report.key_adopted { "taken over" } else { "already shared" }
    );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ServerConfig;
    use crate::vault::MemoryKeyStore;

    struct Device {
        _dir: tempfile::TempDir,
        vault: Vault,
        gate: Mutex<()>,
    }

    fn device(servers: &[&str]) -> Device {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::new(dir.path().to_path_buf(), Box::new(MemoryKeyStore::new()));
        vault.init().unwrap();
        for id in servers {
            vault
                .save_server(&ServerConfig {
                    id: id.to_string(),
                    name: format!("srv-{id}"),
                    host: format!("{id}.example.com"),
                    port: 22,
                    username: "root".into(),
                    password: Some(format!("pw-{id}")),
                    created_at: 1,
                    updated_at: 1,
                    ..Default::default()
                })
                .unwrap();
        }
        Device { _dir: dir, vault, gate: Mutex::new(()) }
    }

    fn ids(device: &Device) -> Vec<String> {
        let mut ids: Vec<String> = device.vault.servers().unwrap().into_iter().map(|s| s.id).collect();
        ids.sort();
        ids
    }

    /// Both ends of one pairing over an in-memory pipe.
    async fn pair(host: &Device, joiner: &Device, shown: &str, typed: &str) -> (Result<Option<PairReport>>, Result<PairReport>) {
        let (mut a, mut b) = tokio::io::duplex(64 * 1024);
        let hosting = async {
            match host_handshake(&mut a, shown).await? {
                Some((channel, name)) => host_trade(&mut a, channel, name, &host.vault, &host.gate).await.map(Some),
                None => Ok(None),
            }
        };
        tokio::join!(hosting, join_exchange(&mut b, typed, &joiner.vault, &joiner.gate))
    }

    #[tokio::test]
    async fn pairing_shares_the_key_and_merges_both_lists() {
        let windows = device(&["old-1", "old-2"]);
        let mac = device(&["new-1"]);
        assert_ne!(windows.vault.sync_key().unwrap(), mac.vault.sync_key().unwrap());
        let key_before = windows.vault.sync_key().unwrap();

        let (hosted, joined) = pair(&windows, &mac, "482913", "482913").await;
        let (hosted, joined) = (hosted.unwrap().unwrap(), joined.unwrap());

        // The device that showed the code keeps its key; the other one takes it
        assert_eq!(windows.vault.sync_key().unwrap(), key_before);
        assert_eq!(mac.vault.sync_key().unwrap(), key_before);
        assert!(joined.key_adopted && !hosted.key_adopted);

        let all = vec!["new-1".to_string(), "old-1".into(), "old-2".into()];
        assert_eq!(ids(&windows), all);
        assert_eq!(ids(&mac), all);
        assert_eq!((hosted.servers, hosted.pulled), (3, 1));
        assert_eq!((joined.servers, joined.pulled), (3, 2));
        assert_eq!(hosted.peer_name, mac.vault.identity().unwrap().name);
        // Passwords travel with the records
        let arrived = windows.vault.find_server("new-1").unwrap().unwrap();
        assert_eq!(arrived.password.as_deref(), Some("pw-new-1"));
    }

    #[tokio::test]
    async fn a_wrong_code_changes_nothing_on_either_side() {
        let host = device(&["a"]);
        let joiner = device(&["b"]);
        let (host_key, joiner_key) = (host.vault.sync_key().unwrap(), joiner.vault.sync_key().unwrap());

        let (hosted, joined) = pair(&host, &joiner, "482913", "482914").await;
        assert!(hosted.unwrap().is_none());
        assert_eq!(joined.unwrap_err().to_string(), WRONG_CODE);

        assert_eq!(host.vault.sync_key().unwrap(), host_key);
        assert_eq!(joiner.vault.sync_key().unwrap(), joiner_key);
        assert_eq!(ids(&host), ["a"]);
        assert_eq!(ids(&joiner), ["b"]);
    }

    #[tokio::test]
    async fn pairing_again_is_a_plain_merge() {
        let host = device(&["a"]);
        let joiner = device(&["b"]);
        pair(&host, &joiner, "000001", "000001").await.1.unwrap();

        joiner.vault.delete_server("a").unwrap();
        let (hosted, joined) = pair(&host, &joiner, "000002", "000002").await;
        let (hosted, joined) = (hosted.unwrap().unwrap(), joined.unwrap());
        assert!(!joined.key_adopted);
        assert_eq!(joined.pulled, 0);
        // The deletion made on one side reaches the other
        assert_eq!(hosted.pulled, 1);
        assert_eq!(ids(&host), ["b"]);
        assert_eq!(ids(&joiner), ["b"]);
    }

    #[tokio::test]
    async fn a_stranger_is_not_answered() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        b.write_all(b"GET / HTTP/1.1\r\nHost: 192.168.1.5\r\n\r\n padding to fill the hello").await.unwrap();
        assert!(host_handshake(&mut a, "482913").await.is_err());
        drop(a);
        let mut reply = Vec::new();
        b.read_to_end(&mut reply).await.unwrap();
        assert!(reply.is_empty());
    }

    #[tokio::test]
    async fn found_and_paired_over_the_network() {
        let host = device(&["a"]);
        let joiner = device(&["b"]);
        let listening = Host::bind(Ipv4Addr::LOCALHOST, 0, 0).unwrap();
        let (code, port) = (listening.code().to_string(), listening.port());
        let discovery = listening.discovery_port().unwrap();
        let status = HostStatus::default();

        let joining = async {
            let host_id = host.vault.identity().unwrap().device_id;
            let joiner_id = joiner.vault.identity().unwrap().device_id;
            // A device does not find itself
            assert!(discover(Duration::from_millis(200), discovery, host_id.clone()).await.is_empty());
            let found = discover(Duration::from_millis(400), discovery, joiner_id).await;
            assert_eq!(found.len(), 1);
            assert_eq!((found[0].device_id.as_str(), found[0].servers), (host_id.as_str(), 1));
            assert_eq!(found[0].name, host.vault.identity().unwrap().name);
            assert_eq!(found[0].addr, SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
            // Typed the way it is shown
            join(&found[0].addr.to_string(), &display_code(&code), &joiner.vault, &joiner.gate).await
        };
        let (hosted, joined) = tokio::join!(listening.serve(&host.vault, &host.gate, &status), joining);
        assert_eq!(hosted.unwrap().servers, 2);
        assert_eq!(joined.unwrap().servers, 2);
        assert_eq!(ids(&host), ids(&joiner));
        assert_eq!(status.wrong_codes.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn three_wrong_codes_end_the_session() {
        let host = device(&["a"]);
        let joiner = device(&["b"]);
        let listening = Host::bind(Ipv4Addr::LOCALHOST, 0, 0).unwrap();
        let target = format!("127.0.0.1:{}", listening.port());
        let wrong = if listening.code() == "111111" { "222222" } else { "111111" };
        let status = HostStatus::default();

        let guessing = async {
            for _ in 0..MAX_WRONG_CODES {
                let refused = join(&target, wrong, &joiner.vault, &joiner.gate).await.unwrap_err();
                assert_eq!(refused.to_string(), WRONG_CODE);
            }
        };
        let (hosted, ()) = tokio::join!(listening.serve(&host.vault, &host.gate, &status), guessing);
        assert!(hosted.unwrap_err().to_string().contains("no longer valid"));
        assert_eq!(status.wrong_codes.load(Ordering::SeqCst), MAX_WRONG_CODES);
        assert_eq!(ids(&host), ["a"]);
        assert_eq!(ids(&joiner), ["b"]);
    }

    #[test]
    fn of_two_waiting_devices_exactly_one_gives_way() {
        let found = |id: &str, servers| Found { name: id.into(), addr: "127.0.0.1:1".parse().unwrap(), device_id: id.into(), servers };
        // The fuller list keeps its code, whatever the ids
        assert!(yields_to(1, "aa", &found("bb", 5)));
        assert!(!yields_to(5, "bb", &found("aa", 1)));
        assert!(yields_to(1, "bb", &found("aa", 5)));
        assert!(!yields_to(5, "aa", &found("bb", 1)));
        // Equal lists: the ids decide, and the two sides agree
        assert!(yields_to(3, "bb", &found("aa", 3)));
        assert!(!yields_to(3, "aa", &found("bb", 3)));
    }

    #[test]
    fn a_refusal_by_macos_is_told_from_a_device_that_is_gone() {
        let at_once = Duration::from_millis(2);
        assert!(looks_blocked(Some(65), at_once, true));
        // Looked for and not found, another error, another network
        assert!(!looks_blocked(Some(65), Duration::from_secs(3), true));
        assert!(!looks_blocked(Some(61), at_once, true));
        assert!(!looks_blocked(None, at_once, true));
        assert!(!looks_blocked(Some(65), at_once, false));

        let (own, mask) = (Ipv4Addr::new(192, 168, 1, 5), Ipv4Addr::new(255, 255, 255, 0));
        assert!(in_subnet(Ipv4Addr::new(192, 168, 1, 6), own, mask));
        assert!(!in_subnet(Ipv4Addr::new(192, 168, 2, 6), own, mask));
    }

    #[tokio::test]
    async fn codes_and_addresses_as_people_type_them() {
        assert_eq!(normalize_code(" 482 913\n").unwrap(), "482913");
        assert_eq!(normalize_code("482-913").unwrap(), "482913");
        assert!(normalize_code("48291").is_err());
        assert!(normalize_code("48291a").is_err());
        assert_eq!(display_code("482913"), "482 913");
        let code = new_code();
        assert_eq!(normalize_code(&code).unwrap(), code);

        assert_eq!(resolve("192.168.1.5").await.unwrap(), "192.168.1.5:47822".parse().unwrap());
        assert_eq!(resolve(" 192.168.1.5:5000 ").await.unwrap(), "192.168.1.5:5000".parse().unwrap());
        assert!(resolve("").await.is_err());
    }
}
