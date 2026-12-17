//! Explicitly advertised, same-account session messages. The discovery directory
//! carries endpoint credentials only. Messages live in the recipient's memory.
use crate::lock;
use fs2::FileExt;
use hmac::{Hmac, Mac};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use std::{
    collections::{BTreeSet, VecDeque},
    fs::{self, File},
    io::{self, Read},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinSet,
};
use uuid::Uuid;

pub const TEXT_LIMIT: usize = 4096;
const FRAME_LIMIT: usize = 28 * 1024;
const DIRECTORY_LIMIT: usize = 128;
const INBOX_LIMIT: usize = 24;
const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    version: u8,
    id: Uuid,
    label: String,
    port: u16,
    key: [u8; 32],
}

#[derive(Deserialize, Serialize)]
struct Hello {
    from: Uuid,
    to: Uuid,
    nonce: Uuid,
}

#[derive(Deserialize, Serialize)]
struct Challenge {
    nonce: Uuid,
    proof: [u8; 32],
}

#[derive(Deserialize, Serialize)]
struct Message {
    id: Uuid,
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Received {
    from: Uuid,
    label: String,
    message_id: Uuid,
    text: String,
}

#[derive(Default)]
struct Inbox {
    open: bool,
    allowed: BTreeSet<Uuid>,
    messages: VecDeque<Received>,
}

struct Session {
    root: PathBuf,
    endpoint: Endpoint,
    inbox: Mutex<Inbox>,
}

pub struct Binding {
    session: Arc<Session>,
    stop: Option<oneshot::Sender<()>>,
    task: Option<thread::JoinHandle<()>>,
    lease: Option<File>,
}

fn directory() -> Result<PathBuf, String> {
    let root = if let Some(path) = std::env::var_os("RPI_INTERCOM_DM_DIR") {
        PathBuf::from(path)
    } else {
        #[cfg(unix)]
        let home = std::env::var_os("HOME");
        #[cfg(not(unix))]
        let home = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("USERPROFILE"));
        PathBuf::from(home.ok_or("missing local user directory")?).join(".rpi-intercom-dm")
    };
    if !root.is_absolute() {
        return Err("Intercom DM directory must be absolute".into());
    }
    private_directory(&root)?;
    Ok(root)
}

fn private_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    };
    #[cfg(not(unix))]
    let created = fs::create_dir(path);
    match created {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err("cannot create local Intercom directory".into()),
    }
    let meta = fs::symlink_metadata(path).map_err(|_| "cannot inspect local Intercom directory")?;
    if !meta.is_dir() {
        return Err("local Intercom requires a real directory".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 || meta.uid() != rustix::process::getuid().as_raw() {
            return Err("local Intercom directory must be private and owned by this user".into());
        }
    }
    Ok(())
}

fn valid_label(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 80 && !value.chars().any(char::is_control)
}

fn valid_text(value: &str) -> bool {
    value.len() <= TEXT_LIMIT && crate::collaboration::text(value, TEXT_LIMIT)
}

fn read_endpoint(root: &Path, id: Uuid) -> Option<Endpoint> {
    let dir = root.join(id.to_string());
    if !fs::symlink_metadata(&dir).ok()?.is_dir() {
        return None;
    }
    let file = dir.join("endpoint.json");
    if !fs::symlink_metadata(&file).ok()?.is_file() {
        return None;
    }
    let mut data = Vec::new();
    File::open(file)
        .ok()?
        .take(1025)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() > 1024 {
        return None;
    }
    let value: Endpoint = serde_json::from_slice(&data).ok()?;
    (value.version == 1 && value.id == id && value.port > 0 && valid_label(&value.label))
        .then_some(value)
}

fn lease_file(dir: &Path) -> Option<File> {
    let path = dir.join("live");
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .ok()
}

fn is_live(dir: &Path) -> bool {
    lease_file(dir).is_some_and(|file| {
        FileExt::try_lock_exclusive(&file).is_err_and(|e| {
            e.kind() == io::ErrorKind::WouldBlock
                || e.raw_os_error() == fs2::lock_contended_error().raw_os_error()
        })
    })
}

fn remove_entry(dir: &Path) {
    let _ = fs::remove_file(dir.join("endpoint.json"));
    let _ = fs::remove_file(dir.join("live"));
    let _ = fs::remove_dir(dir);
}

fn registrations(root: &Path) -> impl Iterator<Item = (Uuid, PathBuf)> {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .take(DIRECTORY_LIMIT * 4)
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| {
            Some((
                Uuid::parse_str(entry.file_name().to_str()?).ok()?,
                entry.path(),
            ))
        })
}

impl Binding {
    pub fn open(label: &str) -> Result<Self, String> {
        if !valid_label(label) {
            return Err("choose a label of 1–80 bytes without control characters".into());
        }
        let root = directory()?;
        let _startup = rpi_extcore::registry::RegistryOwner::acquire(&root.join("discovery"))?;
        let mut live = 0;
        for (_, dir) in registrations(&root) {
            if is_live(&dir) {
                live += 1;
            } else {
                remove_entry(&dir);
            }
        }
        if live >= DIRECTORY_LIMIT {
            return Err("local Intercom session directory is full".into());
        }
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .map_err(|_| "cannot open local Intercom listener")?;
        listener
            .set_nonblocking(true)
            .map_err(|_| "cannot configure local Intercom listener")?;
        let runtime = runtime()?;
        let port = listener
            .local_addr()
            .map_err(|_| "missing local Intercom port")?
            .port();
        let listener = {
            let _enter = runtime.enter();
            TcpListener::from_std(listener).map_err(|_| "cannot prepare local Intercom listener")?
        };
        let id = Uuid::new_v4();
        let dir = root.join(id.to_string());
        private_directory(&dir)?;
        let lease =
            File::create_new(dir.join("live")).map_err(|_| "cannot create local Intercom lease")?;
        FileExt::try_lock_exclusive(&lease).map_err(|_| "cannot lock local Intercom lease")?;
        let mut key = [0; 32];
        for chunk in key.as_chunks_mut::<16>().0 {
            chunk.copy_from_slice(Uuid::new_v4().as_bytes());
        }
        let session = Arc::new(Session {
            root,
            endpoint: Endpoint {
                version: 1,
                id,
                label: label.into(),
                port,
                key,
            },
            inbox: Mutex::new(Inbox {
                open: true,
                ..Inbox::default()
            }),
        });
        let (stop, stopped) = oneshot::channel();
        let mut binding = Self {
            session: session.clone(),
            stop: Some(stop),
            task: None,
            lease: Some(lease),
        };
        binding.task = Some(
            thread::Builder::new()
                .name("intercom-direct".into())
                .spawn(move || runtime.block_on(serve(listener, session, stopped)))
                .map_err(|_| "cannot start local Intercom listener")?,
        );
        let mut file = tempfile::NamedTempFile::new_in(&dir)
            .map_err(|_| "cannot stage local Intercom entry")?;
        serde_json::to_writer(file.as_file_mut(), &binding.session.endpoint)
            .map_err(|_| "cannot write local Intercom entry")?;
        file.persist_noclobber(dir.join("endpoint.json"))
            .map_err(|_| "cannot publish local Intercom entry")?;
        Ok(binding)
    }

    pub fn peers(&self) -> Value {
        let session = &self.session;
        let inbox = lock(&session.inbox);
        let sessions: Vec<_> = registrations(&session.root)
            .filter(|(id, dir)| *id != session.endpoint.id && is_live(dir))
            .filter_map(|(id, _)| read_endpoint(&session.root, id))
            .take(DIRECTORY_LIMIT - 1)
            .map(|entry| json!({"peerId":entry.id,"label":entry.label,"allowed":inbox.allowed.contains(&entry.id)}))
            .collect();
        json!({"peerId":session.endpoint.id,"label":session.endpoint.label,"sessions":sessions,"inboxCount":inbox.messages.len()})
    }

    fn choose(&self) -> Result<Value, String> {
        let listing = self.peers();
        let items: Vec<_> = listing["sessions"].as_array().into_iter().flatten().map(|row| {
            let id = row["peerId"].as_str().unwrap_or_default();
            let label = row["label"].as_str().unwrap_or_default();
            json!({"value":format!("dm:{id}"),"label":label,"description":format!("{id} · {}", if row["allowed"] == true {"allowed"} else {"authorization required"})})
        }).collect();
        if items.is_empty() {
            return Err("no other opted-in local sessions are running".into());
        }
        Ok(json!({"kind":"selector","title":"Choose a local Intercom session","items":items}))
    }

    fn compose(&self, peer: Uuid) -> Result<Value, String> {
        let target = self
            .session
            .peer(peer)
            .ok_or("local session is no longer available")?;
        if !self.session.allowed(peer) {
            return Err(format!(
                "Authorize this session first with /intercom dm allow {peer}"
            ));
        }
        Ok(
            json!({"kind":"editor","title":format!("Private message to {}", target.label),
            "initialText":format!("\n/intercom dm send {peer}")}),
        )
    }

    pub fn allow(&self, peer: Uuid, enabled: bool) -> Result<Value, String> {
        let session = &self.session;
        let mut inbox = lock(&session.inbox);
        if enabled {
            if peer == session.endpoint.id || session.peer(peer).is_none() {
                return Err("select a different running session from the local directory".into());
            }
            if inbox.allowed.len() >= DIRECTORY_LIMIT - 1 && !inbox.allowed.contains(&peer) {
                return Err("local Intercom authorization limit reached".into());
            }
            inbox.allowed.insert(peer);
        } else {
            inbox.allowed.remove(&peer);
        }
        Ok(json!({"peerId":peer,"allowed":enabled}))
    }

    pub fn inbox(&self) -> Value {
        json!({"peerId":self.session.endpoint.id,"messages":lock(&self.session.inbox).messages})
    }

    pub fn send(&self, peer: Uuid, id: Uuid, text: &str) -> Result<Value, String> {
        if !valid_text(text) || id.is_nil() {
            return Err("invalid local Intercom message ID or body".into());
        }
        let session = &self.session;
        if !session.allowed(peer) {
            return Err("local session is not authorized".into());
        }
        let endpoint = session
            .peer(peer)
            .ok_or("local session is no longer available")?;
        runtime()?.block_on(async {
            tokio::time::timeout(
                TIMEOUT,
                session.send(
                    endpoint,
                    Message {
                        id,
                        text: text.into(),
                    },
                ),
            )
            .await
            .map_err(|_| {
                "local delivery unconfirmed; inspect the recipient inbox before retrying"
            })?
        })
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        lock(&self.session.inbox).open = false;
        self.stop.take();
        if let Some(task) = self.task.take() {
            let _ = task.join();
        }
        // Withdraw discovery before closing the lifetime lock. The ID is never reused.
        let dir = self.session.root.join(self.session.endpoint.id.to_string());
        let _ = fs::remove_file(dir.join("endpoint.json"));
        drop(self.lease.take());
        remove_entry(&dir);
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "cannot start local Intercom runtime".into())
}

fn proof(endpoint: &Endpoint, hello: &Hello, nonce: Uuid, role: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(&endpoint.key).expect("fixed-size key");
    mac.update(b"rpi-intercom/session-dm/v1/");
    mac.update(role);
    for id in [hello.from, hello.to, hello.nonce, nonce] {
        mac.update(id.as_bytes());
    }
    mac
}

fn message_proof(
    endpoint: &Endpoint,
    hello: &Hello,
    nonce: Uuid,
    message: &Message,
) -> Hmac<Sha256> {
    let mut mac = proof(endpoint, hello, nonce, b"sender");
    mac.update(message.id.as_bytes());
    mac.update(message.text.as_bytes());
    mac
}

async fn read<T: DeserializeOwned>(stream: &mut TcpStream) -> Result<T, &'static str> {
    let size = stream
        .read_u32()
        .await
        .map_err(|_| "local peer disconnected")? as usize;
    if !(1..=FRAME_LIMIT).contains(&size) {
        return Err("invalid local message frame");
    }
    let mut bytes = vec![0; size];
    stream
        .read_exact(&mut bytes)
        .await
        .map_err(|_| "local peer disconnected")?;
    serde_json::from_slice(&bytes).map_err(|_| "invalid local message frame")
}

async fn write<T: Serialize>(stream: &mut TcpStream, value: &T) -> Result<(), &'static str> {
    let bytes = serde_json::to_vec(value).map_err(|_| "cannot encode local message")?;
    if bytes.len() > FRAME_LIMIT {
        return Err("local message frame too large");
    }
    stream
        .write_u32(bytes.len() as u32)
        .await
        .map_err(|_| "local peer disconnected")?;
    stream
        .write_all(&bytes)
        .await
        .map_err(|_| "local peer disconnected")
}

impl Session {
    fn allowed(&self, id: Uuid) -> bool {
        let inbox = lock(&self.inbox);
        inbox.open && inbox.allowed.contains(&id)
    }

    fn peer(&self, id: Uuid) -> Option<Endpoint> {
        let endpoint = read_endpoint(&self.root, id)?;
        is_live(&self.root.join(id.to_string())).then_some(endpoint)
    }

    async fn send(&self, peer: Endpoint, message: Message) -> Result<Value, String> {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, peer.port))
            .await
            .map_err(|_| "local session is no longer reachable")?;
        let hello = Hello {
            from: self.endpoint.id,
            to: peer.id,
            nonce: Uuid::new_v4(),
        };
        write(&mut stream, &hello).await?;
        let challenge: Result<Challenge, String> = read(&mut stream).await?;
        let challenge = challenge?;
        proof(&peer, &hello, challenge.nonce, b"receiver")
            .verify_slice(&challenge.proof)
            .map_err(|_| "local recipient identity could not be verified")?;
        if !self.allowed(peer.id) {
            return Err("local session authorization changed".into());
        }
        let sender: [u8; 32] = message_proof(&self.endpoint, &hello, challenge.nonce, &message)
            .finalize()
            .into_bytes()
            .into();
        write(&mut stream, &(sender, message)).await.map_err(|_| {
            "local delivery unconfirmed; inspect the recipient inbox before retrying"
        })?;
        read(&mut stream).await.map_err(|_| {
            "local delivery unconfirmed; inspect the recipient inbox before retrying"
        })?
    }

    async fn receive(&self, mut stream: TcpStream) -> Result<(), &'static str> {
        let hello: Hello = read(&mut stream).await?;
        if hello.to != self.endpoint.id || !self.allowed(hello.from) {
            return write(
                &mut stream,
                &Err::<Challenge, _>("local recipient has not authorized this sender"),
            )
            .await;
        }
        let peer = self
            .peer(hello.from)
            .ok_or("local sender is no longer available")?;
        let nonce = Uuid::new_v4();
        let challenge = Challenge {
            nonce,
            proof: proof(&self.endpoint, &hello, nonce, b"receiver")
                .finalize()
                .into_bytes()
                .into(),
        };
        write(&mut stream, &Ok::<_, String>(challenge)).await?;
        let (sender, message): ([u8; 32], Message) = read(&mut stream).await?;
        message_proof(&peer, &hello, nonce, &message)
            .verify_slice(&sender)
            .map_err(|_| "invalid local sender proof")?;
        let result = self.accept(peer, message);
        write(&mut stream, &result).await
    }

    fn accept(&self, peer: Endpoint, message: Message) -> Result<Value, &'static str> {
        let mut inbox = lock(&self.inbox);
        if !inbox.open || !inbox.allowed.contains(&peer.id) {
            return Err("local recipient authorization changed");
        }
        if !valid_text(&message.text) || message.id.is_nil() {
            return Err("invalid local Intercom message");
        }
        let prior = inbox
            .messages
            .iter()
            .find(|m| m.from == peer.id && m.message_id == message.id);
        let status = if let Some(prior) = prior {
            if prior.text != message.text {
                return Err("local message ID already used with different text");
            }
            "duplicate"
        } else {
            if inbox.messages.len() == INBOX_LIMIT {
                inbox.messages.pop_front();
            }
            inbox.messages.push_back(Received {
                from: peer.id,
                label: peer.label,
                message_id: message.id,
                text: message.text,
            });
            "delivered"
        };
        Ok(json!({"status":status,"messageId":message.id,"peerId":self.endpoint.id}))
    }
}

async fn serve(listener: TcpListener, session: Arc<Session>, mut stopped: oneshot::Receiver<()>) {
    let mut requests = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => break,
            _ = requests.join_next(), if !requests.is_empty() => (),
            accepted = listener.accept(), if requests.len() < 8 => {
                let Ok((stream, _)) = accepted else { break };
                let session = session.clone();
                requests.spawn(async move { let _ = tokio::time::timeout(TIMEOUT, session.receive(stream)).await; });
            }
        }
    }
    requests.shutdown().await;
}

pub fn id(value: &str) -> Result<Uuid, String> {
    Uuid::parse_str(value).map_err(|_| "expected a local session UUID".into())
}

impl crate::Owner {
    pub fn direct_command(&self, context: &Value, args: &str) -> Result<Value, String> {
        if context["childAgent"] == true || std::env::var_os("RPI_ORCHESTRATOR_SUBAGENT").is_some()
        {
            return Err("local Intercom requires a root session".into());
        }
        let mut team = lock(&self.team);
        team.bind(crate::field(context, "sessionId", 512)?)?;
        let (operation, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
        let rest = rest.trim_start();
        match operation {
            "on" => {
                if team.direct.is_some() {
                    return Err("local Intercom is already enabled for this session".into());
                }
                let binding = Binding::open(rest)?;
                let listing = binding.peers();
                team.direct = Some(binding);
                Ok(listing)
            }
            "off" if rest.is_empty() => {
                team.direct = None;
                Ok(json!({"status":"disabled"}))
            }
            "" | "help" => Ok(
                json!({"usage":"/intercom dm on <label> | sessions | choose | allow <peerId> | revoke <peerId> | send <peerId> <text> | inbox | off"}),
            ),
            _ => {
                let binding = team
                    .direct
                    .as_ref()
                    .ok_or("enable local messaging with /intercom dm on <label>")?;
                match operation {
                    "sessions" if rest.is_empty() => Ok(binding.peers()),
                    "choose" if rest.is_empty() => binding.choose(),
                    "compose" => binding.compose(id(rest)?),
                    "inbox" if rest.is_empty() => Ok(binding.inbox()),
                    "allow" | "revoke" => binding.allow(id(rest)?, operation == "allow"),
                    "send" => {
                        let (peer, text) = rest
                            .split_once(char::is_whitespace)
                            .ok_or("expected peerId and message text")?;
                        binding.send(id(peer)?, Uuid::new_v4(), text.trim_start())
                    }
                    _ => Err("unknown local Intercom command; use /intercom dm help".into()),
                }
            }
        }
    }
}
