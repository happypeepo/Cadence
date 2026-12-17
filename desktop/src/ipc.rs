//! Local newline-delimited JSON-RPC 2.0 IPC server and client.
//!
//! Uses Unix domain sockets (0600) on Unix and named pipes on Windows. Never binds TCP.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_CONCURRENT_CONNS: usize = 64;
const DEFAULT_CLIENT_TIMEOUT: Duration = Duration::from_secs(30);
/// The session gets a fixed allowance after the recording deadline. Leave room for
/// the desktop to reply before server expiry and for transport before client expiry.
pub fn finalization_timeout() -> Duration {
    Duration::from_secs(12)
}

fn reply_timeout(method: &IpcMethod) -> Duration {
    match method {
        IpcMethod::Dictate { timeout_s, .. } =>
            Duration::from_secs((*timeout_s).clamp(1, 300) + 2) + finalization_timeout(),
        _ => DEFAULT_CLIENT_TIMEOUT - Duration::from_secs(1),
    }
}

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

type Reply = std::result::Result<Value, (i32, String)>;
#[cfg(unix)]
type Peer = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Peer = std::fs::File;

/// The desktop can discard queued or in-flight work when its requester has gone away.
pub struct IpcResponder {
    tx: mpsc::Sender<Reply>,
    peer: Option<Arc<Peer>>,
    deadline: Option<Instant>,
}

impl From<mpsc::Sender<Reply>> for IpcResponder {
    fn from(tx: mpsc::Sender<Reply>) -> Self {
        Self { tx, peer: None, deadline: None }
    }
}

impl IpcResponder {
    pub fn send(&self, reply: Reply) -> std::result::Result<(), mpsc::SendError<Reply>> {
        self.tx.send(reply)
    }

    pub fn is_closed(&self) -> bool {
        self.deadline.is_some_and(|end| Instant::now() >= end)
            || self.peer.as_deref().is_some_and(peer_closed)
    }
}

#[cfg(unix)]
fn peer_closed(peer: &Peer) -> bool {
    use std::os::fd::AsRawFd;
    // A nonblocking peek does not consume the next JSON-RPC line or alter shared fd flags.
    extern "C" {
        fn recv(fd: i32, buf: *mut u8, len: usize, flags: i32) -> isize;
    }
    const MSG_PEEK: i32 = 2;
    #[cfg(target_os = "macos")]
    const MSG_DONTWAIT: i32 = 0x80;
    #[cfg(not(target_os = "macos"))]
    const MSG_DONTWAIT: i32 = 0x40; // Linux
    let mut byte = 0u8;
    match unsafe { recv(peer.as_raw_fd(), &mut byte, 1, MSG_PEEK | MSG_DONTWAIT) } {
        0 => true,
        -1 => !matches!(std::io::Error::last_os_error().kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted),
        _ => false,
    }
}

#[cfg(windows)]
fn peer_closed(peer: &Peer) -> bool {
    use std::os::windows::io::AsRawHandle;
    win_pipe::closed(peer.as_raw_handle())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IpcMethod {
    Focus,
    Toggle,
    Start,
    Stop,
    Cancel,
    Status,
    Last,
    History {
        query: Option<String>,
        limit: usize,
    },
    Dictate {
        no_paste: bool,
        language: Option<String>,
        timeout_s: u64,
        source: String,
    },
    SetLanguage(Option<String>),
    SetEngine(String),
    ReloadDictionary,
    AddDictionaryTerm {
        from: Vec<String>,
        to: String,
        case_sensitive: bool,
    },
    SetWorkspaceVocab {
        workspace: String,
        rules: Vec<(Vec<String>, String)>,
    },
    ListSnippets,
    AddSnippet {
        trigger: String,
        body: String,
        prefix_required: bool,
    },
    GetDictionary,
    NotesList {
        query: Option<String>,
        limit: usize,
    },
    NoteGet {
        id: String,
    },
    LastDraw,
}

impl IpcMethod {
    pub fn to_wire(&self) -> (&'static str, Value) {
        match self {
            Self::Focus => ("focus", json!({})),
            Self::Toggle => ("toggle", json!({})),
            Self::Start => ("start", json!({})),
            Self::Stop => ("stop", json!({})),
            Self::Cancel => ("cancel", json!({})),
            Self::Status => ("status", json!({})),
            Self::Last => ("last", json!({})),
            Self::History { query, limit } => (
                "history",
                json!({ "query": query, "limit": limit }),
            ),
            Self::Dictate { no_paste, language, timeout_s, source } => (
                "dictate",
                json!({
                    "no_paste": no_paste,
                    "language": language,
                    "timeout_s": timeout_s,
                    "source": source,
                }),
            ),
            Self::SetLanguage(language) => ("set_language", json!({ "language": language })),
            Self::SetEngine(engine) => ("set_engine", json!({ "engine": engine })),
            Self::ReloadDictionary => ("reload_dictionary", json!({})),
            Self::AddDictionaryTerm { from, to, case_sensitive } => (
                "add_dictionary_term",
                json!({
                    "from": from,
                    "to": to,
                    "case_sensitive": case_sensitive,
                }),
            ),
            Self::SetWorkspaceVocab { workspace, rules } => (
                "set_workspace_vocab",
                json!({
                    "workspace": workspace,
                    "rules": rules,
                }),
            ),
            Self::ListSnippets => ("list_snippets", json!({})),
            Self::AddSnippet { trigger, body, prefix_required } => (
                "add_snippet",
                json!({
                    "trigger": trigger,
                    "body": body,
                    "prefix_required": prefix_required,
                }),
            ),
            Self::GetDictionary => ("get_dictionary", json!({})),
            Self::NotesList { query, limit } => (
                "notes_list",
                json!({ "query": query, "limit": limit }),
            ),
            Self::NoteGet { id } => ("note_get", json!({ "id": id })),
            Self::LastDraw => ("last_draw", json!({})),
        }
    }

    pub fn from_wire(method: &str, params: Value) -> std::result::Result<Self, (i32, String)> {
        let invalid = |msg: String| (-32602, msg);
        if matches!(method, "start" | "toggle" | "cancel" | "stop")
            && !params.is_null() && !params.as_object().is_some_and(|m| m.is_empty())
        {
            return Err(invalid("control takes no arguments".into()));
        }
        match method {
            "focus" => Ok(Self::Focus),
            "toggle" => Ok(Self::Toggle),
            "start" => Ok(Self::Start),
            "stop" => Ok(Self::Stop),
            "cancel" => Ok(Self::Cancel),
            "status" => Ok(Self::Status),
            "last" => Ok(Self::Last),
            "history" => {
                #[derive(Deserialize)]
                struct Params {
                    #[serde(default)]
                    query: Option<String>,
                    #[serde(default = "default_history_limit")]
                    limit: usize,
                }
                let p: Params = parse_params(params).map_err(invalid)?;
                Ok(Self::History { query: p.query, limit: p.limit })
            }
            "dictate" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Params {
                    #[serde(default = "return_only")]
                    no_paste: bool,
                    #[serde(default)]
                    language: Option<String>,
                    #[serde(default = "default_dictate_timeout")]
                    timeout_s: u64,
                    #[serde(default = "default_dictate_source")]
                    source: String,
                }
                let p: Params = parse_params(params).map_err(invalid)?;
                if !(1..=300).contains(&p.timeout_s)
                    || p.language.as_deref().is_some_and(|l| !valid_language(l))
                {
                    return Err(invalid("expected a language code and a timeout of 1 to 300 seconds".into()));
                }
                Ok(Self::Dictate {
                    no_paste: p.no_paste,
                    language: p.language,
                    timeout_s: p.timeout_s,
                    source: p.source,
                })
            }
            "set_language" => {
                let lang = match params {
                    Value::Null => None,
                    Value::String(s) => Some(s),
                    Value::Object(mut map) => match map.remove("language") {
                        None | Some(Value::Null) => None,
                        Some(Value::String(s)) => Some(s),
                        Some(_) => return Err(invalid("`language` must be a string or null".into())),
                    },
                    _ => return Err(invalid("expected object, string, or null".into())),
                };
                if lang.as_deref().is_some_and(|l| !valid_language(l)) {
                    return Err(invalid("expected a language code".into()));
                }
                Ok(Self::SetLanguage(lang))
            }
            "set_engine" => {
                let engine = match params {
                    Value::String(s) => s,
                    Value::Object(mut map) => match map.remove("engine") {
                        Some(Value::String(s)) if !s.trim().is_empty() => s,
                        _ => return Err(invalid("missing non-empty `engine` string".into())),
                    },
                    _ => return Err(invalid("expected object with `engine` string".into())),
                };
                if engine.trim().is_empty() {
                    return Err(invalid("`engine` cannot be empty".into()));
                }
                Ok(Self::SetEngine(engine))
            }
            "reload_dictionary" => Ok(Self::ReloadDictionary),
            "add_dictionary_term" => {
                #[derive(Deserialize)]
                struct Params {
                    from: OneOrManyStrings,
                    to: String,
                    #[serde(default)]
                    case_sensitive: bool,
                }
                let p: Params = parse_params(params).map_err(invalid)?;
                let from: Vec<String> = p
                    .from
                    .into_vec()
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if from.is_empty() {
                    return Err(invalid("`from` must contain at least one non-empty phrase".into()));
                }
                if p.to.trim().is_empty() {
                    return Err(invalid("`to` cannot be empty".into()));
                }
                Ok(Self::AddDictionaryTerm {
                    from,
                    to: p.to,
                    case_sensitive: p.case_sensitive,
                })
            }
            "set_workspace_vocab" => {
                #[derive(Deserialize)]
                struct Params {
                    workspace: String,
                    #[serde(default)]
                    rules: Vec<(Vec<String>, String)>,
                }
                let p: Params = parse_params(params).map_err(invalid)?;
                if p.workspace.trim().is_empty() {
                    return Err(invalid("`workspace` cannot be empty".into()));
                }
                Ok(Self::SetWorkspaceVocab {
                    workspace: p.workspace,
                    rules: p.rules,
                })
            }
            "list_snippets" => Ok(Self::ListSnippets),
            "add_snippet" => {
                #[derive(Deserialize)]
                struct Params {
                    trigger: String,
                    body: String,
                    #[serde(default)]
                    prefix_required: bool,
                }
                let p: Params = parse_params(params).map_err(invalid)?;
                if p.trigger.trim().is_empty() {
                    return Err(invalid("`trigger` cannot be empty".into()));
                }
                Ok(Self::AddSnippet {
                    trigger: p.trigger,
                    body: p.body,
                    prefix_required: p.prefix_required,
                })
            }
            "get_dictionary" => Ok(Self::GetDictionary),
            "notes_list" => {
                #[derive(Deserialize)]
                struct Params {
                    #[serde(default)]
                    query: Option<String>,
                    #[serde(default = "default_history_limit")]
                    limit: usize,
                }
                let p: Params = parse_params(params).map_err(invalid)?;
                Ok(Self::NotesList {
                    query: p.query,
                    limit: p.limit,
                })
            }
            "note_get" => {
                #[derive(Deserialize)]
                struct Params {
                    id: String,
                }
                let p: Params = parse_params(params).map_err(invalid)?;
                if p.id.trim().is_empty() {
                    return Err(invalid("`id` cannot be empty".into()));
                }
                Ok(Self::NoteGet { id: p.id })
            }
            "last_draw" => Ok(Self::LastDraw),
            _ => Err((-32601, format!("method not found: {method}"))),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrManyStrings {
    One(String),
    Many(Vec<String>),
}

impl OneOrManyStrings {
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::One(s) => vec![s],
            Self::Many(v) => v,
        }
    }
}

fn default_history_limit() -> usize {
    20
}

fn return_only() -> bool {
    true
}

pub fn valid_language(lang: &str) -> bool {
    let mut parts = lang.split('-');
    parts.next().is_some_and(|l| (2..=3).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphabetic()))
        && lang.len() <= 35
        && parts.all(|part| (1..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn default_dictate_timeout() -> u64 {
    30
}

fn default_dictate_source() -> String {
    "ipc".into()
}

fn parse_params<T: for<'de> Deserialize<'de>>(params: Value) -> std::result::Result<T, String> {
    let normalized = if params.is_null() { json!({}) } else { params };
    serde_json::from_value(normalized).map_err(|e| format!("invalid params: {e}"))
}

/// Returns the default IPC endpoint path for the current OS.
pub fn default_socket_path(config_dir: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        macos_socket_path(config_dir, current_uid())
    } else if cfg!(windows) {
        let user = std::env::var("USERNAME")
            .ok()
            .or_else(|| std::env::var("USER").ok());
        windows_pipe_path(user.as_deref())
    } else {
        linux_socket_path(std::env::var_os("XDG_RUNTIME_DIR").as_deref(), config_dir)
    }
}

fn linux_socket_path(xdg_runtime_dir: Option<&OsStr>, config_dir: &Path) -> PathBuf {
    if let Some(runtime_dir) = xdg_runtime_dir.filter(|s| !s.is_empty()) {
        PathBuf::from(runtime_dir).join("cadence/ctl.sock")
    } else {
        config_dir.join("ctl.sock")
    }
}

fn macos_socket_path(config_dir: &Path, uid: &str) -> PathBuf {
    let candidate = config_dir.join("ctl.sock");
    // macOS sockaddr_un.sun_path is 104 bytes including NUL; enforce < 100 bytes.
    if candidate.as_os_str().as_encoded_bytes().len() < 100 {
        candidate
    } else {
        let clean_uid: String = uid.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let suffix = if clean_uid.is_empty() { "0" } else { &clean_uid };
        PathBuf::from(format!("/tmp/cadence-{suffix}.sock"))
    }
}

fn windows_pipe_path(user: Option<&str>) -> PathBuf {
    let clean: String = user
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    let suffix = if clean.is_empty() { "user" } else { &clean };
    PathBuf::from(format!(r"\\.\pipe\cadence-ctl-{suffix}"))
}

fn current_uid() -> &'static str {
    static UID: OnceLock<String> = OnceLock::new();
    UID.get_or_init(|| {
        if let Ok(uid) = std::env::var("UID") {
            let trimmed = uid.trim();
            if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
                return trimmed.to_string();
            }
        }
        if let Ok(out) = std::process::Command::new("/usr/bin/id").arg("-u").output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) {
                    return s;
                }
            }
        }
        std::process::id().to_string()
    })
}

/// JSON-RPC 2.0 request envelope.
#[derive(Deserialize)]
struct RpcRequest {
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: Option<String>,
    #[serde(default)]
    params: Value,
}

fn rpc_ok(id: Value, result: Value) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
    .to_string()
}

fn rpc_err(id: Value, code: i32, message: impl Into<String>) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
    .to_string()
}

fn read_bounded_line<R: BufRead>(reader: &mut R, buf: &mut String, max_bytes: usize) -> Result<usize> {
    let mut total = 0usize;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(total);
        }
        let (done, used) = match available.iter().position(|&b| b == b'\n') {
            Some(idx) => (true, idx + 1),
            None => (false, available.len()),
        };
        if total + used > max_bytes {
            bail!("request exceeds {max_bytes} bytes");
        }
        let chunk = std::str::from_utf8(&available[..used]).context("request is not valid UTF-8")?;
        buf.push_str(chunk);
        reader.consume(used);
        total += used;
        if done {
            return Ok(total);
        }
    }
}

fn process_json_rpc_line<F>(line: &str, dispatch: &Arc<Mutex<F>>, peer: &Arc<Peer>) -> Option<String>
where
    F: FnMut(IpcMethod, IpcResponder) + Send + 'static,
{
    let req: RpcRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => return Some(rpc_err(Value::Null, -32700, format!("parse error: {e}"))),
    };
    let id = req.id?;
    if req.jsonrpc.as_deref() != Some("2.0") {
        return Some(rpc_err(id, -32600, "invalid request: jsonrpc must be \"2.0\""));
    }
    let Some(method_name) = req.method.as_deref() else {
        return Some(rpc_err(id, -32600, "invalid request: missing method"));
    };
    let ipc_method = match IpcMethod::from_wire(method_name, req.params) {
        Ok(m) => m,
        Err((code, msg)) => return Some(rpc_err(id, code, msg)),
    };

    let timeout = reply_timeout(&ipc_method);
    let (tx, rx) = mpsc::channel();
    {
        let mut guard = match dispatch.lock() {
            Ok(g) => g,
            Err(_) => return Some(rpc_err(id, -32603, "IPC dispatcher lock poisoned")),
        };
        guard(ipc_method, IpcResponder {
            tx, peer: Some(Arc::clone(peer)), deadline: Some(Instant::now() + timeout),
        });
    }

    match rx.recv_timeout(timeout) {
        Ok(Ok(val)) => Some(rpc_ok(id, val)),
        Ok(Err((code, msg))) => Some(rpc_err(id, code, msg)),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Some(rpc_err(id, -32603, "IPC request timed out waiting for app response"))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Some(rpc_err(id, -32603, "IPC handler closed before replying"))
        }
    }
}

/// Local IPC server listening on a Unix domain socket (0600) or Windows named pipe.
pub struct IpcServer {
    path: PathBuf,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl IpcServer {
    /// Starts the IPC server at `path`, cleaning up stale sockets via connect probe.
    pub fn start<F>(path: impl AsRef<Path>, dispatch: F) -> Result<Self>
    where
        F: FnMut(IpcMethod, IpcResponder) + Send + 'static,
    {
        let path = path.as_ref().to_path_buf();
        let shutdown = Arc::new(AtomicBool::new(false));
        let dispatch = Arc::new(Mutex::new(dispatch));
        let thread = start_platform_server(&path, Arc::clone(&shutdown), dispatch)?;
        Ok(Self {
            path,
            shutdown,
            thread: Some(thread),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let woke = wake_listener(&self.path);
        if let Some(handle) = self.thread.take() {
            if woke {
                let _ = handle.join();
            }
        }
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(unix)]
fn start_platform_server<F>(
    path: &Path,
    shutdown: Arc<AtomicBool>,
    dispatch: Arc<Mutex<F>>,
) -> Result<JoinHandle<()>>
where
    F: FnMut(IpcMethod, IpcResponder) + Send + 'static,
{
    use std::io::ErrorKind;
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating IPC socket directory {}", parent.display()))?;
    }

    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_socket() {
            match UnixStream::connect(path) {
                Ok(_) => bail!("another Cadence instance is already listening on {}", path.display()),
                Err(e) if matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) => {
                    if let Err(rem_err) = std::fs::remove_file(path) {
                        if rem_err.kind() != ErrorKind::NotFound {
                            return Err(rem_err)
                                .with_context(|| format!("removing stale socket {}", path.display()));
                        }
                    }
                }
                Err(e) => {
                    return Err(e).with_context(|| format!("probing socket {}", path.display()));
                }
            }
        } else {
            bail!("non-socket path already exists at {}", path.display());
        }
    }

    let listener = UnixListener::bind(path)
        .with_context(|| format!("binding Unix IPC socket at {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("setting 0600 permissions on {}", path.display()))?;

    let active = Arc::new(AtomicUsize::new(0));
    let handle = std::thread::Builder::new()
        .name("cadence-ipc".into())
        .spawn(move || {
            for incoming in listener.incoming() {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = incoming else {
                    if shutdown.load(Ordering::SeqCst) {
                        break;
                    }
                    continue;
                };
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                if active.load(Ordering::Relaxed) >= MAX_CONCURRENT_CONNS {
                    let mut s = stream;
                    let _ = writeln!(s, "{}", rpc_err(Value::Null, -32603, "server busy"));
                    continue;
                }
                let active_guard = ActiveConn::new(Arc::clone(&active));
                let dispatch = Arc::clone(&dispatch);
                let _ = std::thread::Builder::new()
                    .name("cadence-ipc-conn".into())
                    .spawn(move || {
                        let _guard = active_guard;
                        handle_unix_stream(stream, dispatch);
                    });
            }
        })
        .context("spawning IPC listener thread")?;

    Ok(handle)
}

#[cfg(unix)]
fn handle_unix_stream<F>(stream: std::os::unix::net::UnixStream, dispatch: Arc<Mutex<F>>)
where
    F: FnMut(IpcMethod, IpcResponder) + Send + 'static,
{
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let Ok(writer_stream) = stream.try_clone() else {
        return;
    };
    handle_rw_pair(stream, writer_stream, dispatch);
}

fn handle_rw_pair<F>(reader: Peer, mut writer: Peer, dispatch: Arc<Mutex<F>>)
where
    F: FnMut(IpcMethod, IpcResponder) + Send + 'static,
{
    let Ok(peer) = reader.try_clone() else { return };
    let peer = Arc::new(peer);
    let mut buf_reader = BufReader::new(reader);
    let mut line = String::new();
    loop {
        line.clear();
        match read_bounded_line(&mut buf_reader, &mut line, MAX_LINE_BYTES) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                let resp = rpc_err(Value::Null, -32700, format!("read error: {e}"));
                let _ = writeln!(writer, "{resp}");
                let _ = writer.flush();
                break;
            }
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(resp) = process_json_rpc_line(trimmed, &dispatch, &peer) {
            if writeln!(writer, "{resp}").is_err() || writer.flush().is_err() {
                break;
            }
        }
    }
}

struct ActiveConn(Arc<AtomicUsize>);

impl ActiveConn {
    fn new(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Self(counter)
    }
}

impl Drop for ActiveConn {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(unix)]
fn wake_listener(path: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(path).is_ok()
}

#[cfg(windows)]
fn wake_listener(path: &Path) -> bool {
    std::fs::OpenOptions::new().read(true).write(true).open(path).is_ok()
}

#[cfg(windows)]
mod win_pipe {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
    use std::path::Path;

    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;

    #[repr(C)]
    struct SecurityAttributes {
        size: u32,
        descriptor: *mut c_void,
        inherit: i32,
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text: *const u16, revision: u32, out: *mut *mut c_void, size: *mut u32
        ) -> i32;
    }
    const PIPE_UNLIMITED_INSTANCES: u32 = 255;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateNamedPipeW(
            lpName: *const u16,
            dwOpenMode: u32,
            dwPipeMode: u32,
            nMaxInstances: u32,
            nOutBufferSize: u32,
            nInBufferSize: u32,
            nDefaultTimeOut: u32,
            lpSecurityAttributes: *const SecurityAttributes,
        ) -> RawHandle;
        fn PeekNamedPipe(handle: RawHandle, buffer: *mut c_void, size: u32, read: *mut u32,
            available: *mut u32, left: *mut u32) -> i32;
        fn LocalFree(handle: *mut c_void) -> *mut c_void;
        fn ConnectNamedPipe(hNamedPipe: RawHandle, lpOverlapped: *mut c_void) -> i32;
        fn DisconnectNamedPipe(hNamedPipe: RawHandle) -> i32;
        fn FlushFileBuffers(hFile: RawHandle) -> i32;
        fn GetLastError() -> u32;
    }

    pub fn to_wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    pub fn closed(handle: RawHandle) -> bool {
        let null = std::ptr::null_mut;
        unsafe { PeekNamedPipe(handle, std::ptr::null_mut(), 0, null(), null(), null()) == 0 }
    }

    pub fn create_instance(wide_name: &[u16], first: bool) -> std::io::Result<OwnedHandle> {
        // Protected DACL granting only the owner access. Reject remote clients independently.
        let sddl: Vec<_> = "D:P(A;;GA;;;OW)".encode_utf16().chain(Some(0)).collect();
        let mut attrs = SecurityAttributes {
            size: std::mem::size_of::<SecurityAttributes>() as u32,
            descriptor: std::ptr::null_mut(),
            inherit: 0,
        };
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(), 1, &mut attrs.descriptor, std::ptr::null_mut()
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let handle = unsafe {
            CreateNamedPipeW(
                wide_name.as_ptr(),
                PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 },
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                &attrs,
            )
        };
        let err = std::io::Error::last_os_error();
        unsafe { LocalFree(attrs.descriptor); }
        if handle as isize == INVALID_HANDLE_VALUE {
            return Err(err);
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    pub fn accept_instance(handle: RawHandle) -> std::io::Result<()> {
        let ok = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
        if ok != 0 {
            return Ok(());
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_PIPE_CONNECTED {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(err as i32))
        }
    }

    pub fn finish_instance(handle: RawHandle) {
        unsafe {
            FlushFileBuffers(handle);
            DisconnectNamedPipe(handle);
        }
    }
}

#[cfg(windows)]
fn start_platform_server<F>(
    path: &Path,
    shutdown: Arc<AtomicBool>,
    dispatch: Arc<Mutex<F>>,
) -> Result<JoinHandle<()>>
where
    F: FnMut(IpcMethod, IpcResponder) + Send + 'static,
{
    use std::os::windows::io::AsRawHandle;

    let wide = win_pipe::to_wide(path);
    // Create the first pipe instance synchronously so the endpoint exists before start() returns.
    let first = win_pipe::create_instance(&wide, true)
        .with_context(|| format!("creating Windows named pipe at {}", path.display()))?;
    let active = Arc::new(AtomicUsize::new(0));

    let handle = std::thread::Builder::new()
        .name("cadence-ipc".into())
        .spawn(move || {
            let mut next_pipe = Some(first);
            while !shutdown.load(Ordering::SeqCst) {
                let pipe = match next_pipe.take() {
                    Some(p) => p,
                    None => match win_pipe::create_instance(&wide, false) {
                        Ok(p) => p,
                        Err(_) => break,
                    },
                };
                if win_pipe::accept_instance(pipe.as_raw_handle()).is_err() {
                    break;
                }
                if shutdown.load(Ordering::SeqCst) {
                    win_pipe::finish_instance(pipe.as_raw_handle());
                    break;
                }
                if active.load(Ordering::Relaxed) >= MAX_CONCURRENT_CONNS {
                    win_pipe::finish_instance(pipe.as_raw_handle());
                    continue;
                }
                let active_guard = ActiveConn::new(Arc::clone(&active));
                let dispatch = Arc::clone(&dispatch);
                let _ = std::thread::Builder::new()
                    .name("cadence-ipc-conn".into())
                    .spawn(move || {
                        let _guard = active_guard;
                        let file: std::fs::File = pipe.into();
                        if let (Ok(reader), Ok(writer)) = (file.try_clone(), file.try_clone()) {
                            handle_rw_pair(reader, writer, dispatch);
                        }
                        win_pipe::finish_instance(file.as_raw_handle());
                    });
            }
        })
        .context("spawning Windows IPC listener thread")?;

    Ok(handle)
}

/// Client for sending newline-delimited JSON-RPC 2.0 requests to a running `IpcServer`.
#[derive(Clone, Debug)]
pub struct IpcClient {
    path: PathBuf,
    timeout: Duration,
}

impl IpcClient {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            timeout: DEFAULT_CLIENT_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn call(&self, method: &IpcMethod) -> Result<Value> {
        let (name, params) = method.to_wire();
        if matches!(method, IpcMethod::Dictate { .. }) {
            let timeout = reply_timeout(method) + Duration::from_secs(3);
            return self.clone().with_timeout(timeout).request(name, params);
        }
        self.request(name, params)
    }

    pub fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let payload = format!("{req}\n");

        let resp_line = self.send_and_read(&payload)?;
        let resp: Value = serde_json::from_str(resp_line.trim())
            .with_context(|| format!("invalid JSON-RPC response from {}", self.path.display()))?;

        if let Some(err) = resp.get("error") {
            let code = err.get("code").and_then(|c| c.as_i64()).unwrap_or(-32603);
            let msg = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("unknown IPC error");
            return Err(anyhow!("IPC error ({code}): {msg}"));
        }
        resp.get("result")
            .cloned()
            .ok_or_else(|| anyhow!("JSON-RPC response missing both result and error"))
    }

    #[cfg(unix)]
    fn send_and_read(&self, payload: &str) -> Result<String> {
        use std::os::unix::net::UnixStream;

        let mut stream = UnixStream::connect(&self.path).with_context(|| {
            format!(
                "Cadence desktop app is not running (failed to connect to {})",
                self.path.display()
            )
        })?;
        let _ = stream.set_read_timeout(Some(self.timeout));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        stream.write_all(payload.as_bytes())?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let n = read_bounded_line(&mut reader, &mut line, MAX_LINE_BYTES)?;
        if n == 0 {
            bail!("IPC server closed connection before replying");
        }
        Ok(line)
    }

    #[cfg(windows)]
    fn send_and_read(&self, payload: &str) -> Result<String> {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)
            .with_context(|| {
                format!(
                    "Cadence desktop app is not running (failed to open pipe {})",
                    self.path.display()
                )
            })?;
        file.write_all(payload.as_bytes())?;
        file.flush()?;

        let mut reader = BufReader::new(file);
        let mut line = String::new();
        let n = read_bounded_line(&mut reader, &mut line, MAX_LINE_BYTES)?;
        if n == 0 {
            bail!("IPC server closed pipe before replying");
        }
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "cad-ipc-{tag}-{}-{}",
            std::process::id(),
            NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn socket_paths_follow_platform_rules() {
        let cfg = Path::new("/home/alice/.config/dev.cadence.desktop");
        assert_eq!(
            linux_socket_path(Some(OsStr::new("/run/user/1000")), cfg),
            PathBuf::from("/run/user/1000/cadence/ctl.sock")
        );
        assert_eq!(
            linux_socket_path(Some(OsStr::new("")), cfg),
            cfg.join("ctl.sock")
        );
        assert_eq!(linux_socket_path(None, cfg), cfg.join("ctl.sock"));

        let short_mac = Path::new("/Users/a/Library/Application Support/dev.cadence.desktop");
        assert_eq!(
            macos_socket_path(short_mac, "501"),
            short_mac.join("ctl.sock")
        );

        let long_mac = PathBuf::from(format!("/Users/{}/Library/Application Support/dev.cadence.desktop", "x".repeat(80)));
        assert!(long_mac.join("ctl.sock").as_os_str().as_encoded_bytes().len() >= 100);
        assert_eq!(
            macos_socket_path(&long_mac, "501"),
            PathBuf::from("/tmp/cadence-501.sock")
        );

        assert_eq!(
            windows_pipe_path(Some("alice_1")),
            PathBuf::from(r"\\.\pipe\cadence-ctl-alice_1")
        );
        assert_eq!(
            windows_pipe_path(None),
            PathBuf::from(r"\\.\pipe\cadence-ctl-user")
        );
    }

    #[test]
    fn ipc_method_round_trips_all_variants() {
        let cases = vec![
            IpcMethod::Focus,
            IpcMethod::Toggle,
            IpcMethod::Start,
            IpcMethod::Stop,
            IpcMethod::Cancel,
            IpcMethod::Status,
            IpcMethod::Last,
            IpcMethod::History { query: Some("hello".into()), limit: 10 },
            IpcMethod::Dictate {
                no_paste: true,
                language: Some("en".into()),
                timeout_s: 45,
                source: "mcp".into(),
            },
            IpcMethod::SetLanguage(Some("de".into())),
            IpcMethod::SetLanguage(None),
            IpcMethod::SetEngine("nano-q4".into()),
            IpcMethod::ReloadDictionary,
            IpcMethod::AddDictionaryTerm {
                from: vec!["cadence dot rs".into()],
                to: "cadence.rs".into(),
                case_sensitive: true,
            },
            IpcMethod::SetWorkspaceVocab {
                workspace: "/repo".into(),
                rules: vec![(vec!["insert dot rs".into()], "insert.rs".into())],
            },
            IpcMethod::ListSnippets,
            IpcMethod::AddSnippet {
                trigger: "sig".into(),
                body: "Best,".into(),
                prefix_required: true,
            },
            IpcMethod::GetDictionary,
        ];

        for method in cases {
            let (name, params) = method.to_wire();
            let parsed = IpcMethod::from_wire(name, params).unwrap();
            assert_eq!(parsed, method);
        }
    }

    #[test]
    fn dictate_lifetime_covers_long_recordings_and_default_is_text_only() {
        for secs in [1, 179, 180, 181, 300] {
            let method = IpcMethod::from_wire("dictate", json!({"timeout_s": secs})).unwrap();
            assert!(matches!(method, IpcMethod::Dictate { no_paste: true, .. }));
            let budget = reply_timeout(&method);
            assert_eq!(budget, Duration::from_secs(secs + 14));
            assert!(budget > Duration::from_secs(secs) + finalization_timeout());
        }
        for invalid in [
            json!({"timeout_s": 0}), json!({"timeout_s": 301}), json!({"no_paste": 0}),
            json!({"language": ""}), json!({"language":"en-US "}), json!({"no_past": true})
        ] {
            assert!(IpcMethod::from_wire("dictate", invalid).is_err());
        }
        assert!(IpcMethod::from_wire("start", json!({"no_paste":true})).is_err());
        assert!(IpcMethod::from_wire("dictate", json!({"language":"en-GB"})).is_ok());
        assert!(reply_timeout(&IpcMethod::Status) < DEFAULT_CLIENT_TIMEOUT);
    }

    #[test]
    #[cfg(unix)]
    fn responder_detects_disconnect_and_expiry_without_consuming_requests() {
        use std::io::Read;
        let (mut client, mut server) = Peer::pair().unwrap();
        let (tx, _rx) = mpsc::channel();
        let mut reply = IpcResponder { tx, peer: Some(Arc::new(server.try_clone().unwrap())), deadline: None };
        assert!(!reply.is_closed());
        client.write_all(b"X").unwrap();
        assert!(!reply.is_closed());
        let mut byte = [0];
        server.read_exact(&mut byte).unwrap();
        assert_eq!(byte[0], b'X');
        reply.deadline = Some(Instant::now());
        assert!(reply.is_closed());
        reply.deadline = None;
        drop(client);
        assert!(reply.is_closed());
    }

    #[test]
    fn server_and_client_round_trip_and_cleanup_stale_socket() {
        let dir = temp_dir("roundtrip");
        #[cfg(unix)]
        let sock = dir.join("ctl.sock");
        #[cfg(windows)]
        let sock = windows_pipe_path(Some(&format!("test-{}", std::process::id())));

        // Pre-create a stale socket file by binding and dropping a listener without unlinking.
        #[cfg(unix)]
        {
            let stale = std::os::unix::net::UnixListener::bind(&sock).unwrap();
            drop(stale);
            // Parallel tests spawning child processes on macOS can briefly inherit an fd before
            // FIOCLEX completes; wait until the OS confirms no listener holds the socket open.
            for _ in 0..50 {
                if std::os::unix::net::UnixStream::connect(&sock).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(sock.exists());
        }

        let server = IpcServer::start(&sock, |method, reply| {
            let resp = match method {
                IpcMethod::Status => Ok(json!({ "state": "idle", "engine": "nano-q4" })),
                IpcMethod::Dictate { no_paste, source, .. } => {
                    Ok(json!({ "text": "hello world", "no_paste": no_paste, "source": source }))
                }
                IpcMethod::SetEngine(e) if e == "bad" => Err((-32000, "unknown engine".into())),
                other => Ok(json!({ "echo": format!("{other:?}") })),
            };
            let _ = reply.send(resp);
        })
        .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);

            // Second server on an active socket must fail without clobbering it.
            let second = IpcServer::start(&sock, |_, _| {});
            assert!(second.is_err());
        }

        let client = IpcClient::new(&sock);
        let status = client.request("status", json!({})).unwrap();
        assert_eq!(status["state"], "idle");

        let dictated = client
            .call(&IpcMethod::Dictate {
                no_paste: true,
                language: None,
                timeout_s: 15,
                source: "mcp".into(),
            })
            .unwrap();
        assert_eq!(dictated["text"], "hello world");
        assert_eq!(dictated["no_paste"], true);

        let err = client.request("set_engine", json!({ "engine": "bad" })).unwrap_err();
        assert!(err.to_string().contains("unknown engine"));

        let missing = client.request("no_such_method", json!({})).unwrap_err();
        assert!(missing.to_string().contains("-32601"));

        drop(server);
        #[cfg(unix)]
        assert!(!sock.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
