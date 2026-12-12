//! Local newline-delimited JSON-RPC 2.0 IPC server and client.
//!
//! Uses Unix domain sockets (0600) on Unix and named pipes on Windows. Never binds TCP.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_CONCURRENT_CONNS: usize = 64;
const DEFAULT_CLIENT_TIMEOUT: Duration = Duration::from_secs(30);
const REPLY_WAIT_TIMEOUT: Duration = Duration::from_secs(180);

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

pub type IpcResponder = mpsc::Sender<std::result::Result<Value, (i32, String)>>;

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
        }
    }

    pub fn from_wire(method: &str, params: Value) -> std::result::Result<Self, (i32, String)> {
        let invalid = |msg: String| (-32602, msg);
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
                struct Params {
                    #[serde(default)]
                    no_paste: bool,
                    #[serde(default)]
                    language: Option<String>,
                    #[serde(default = "default_dictate_timeout")]
                    timeout_s: u64,
                    #[serde(default = "default_dictate_source")]
                    source: String,
                }
                let p: Params = parse_params(params).map_err(invalid)?;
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

fn process_json_rpc_line<F>(line: &str, dispatch: &Arc<Mutex<F>>) -> Option<String>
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

    let (tx, rx) = mpsc::channel();
    {
        let mut guard = match dispatch.lock() {
            Ok(g) => g,
            Err(_) => return Some(rpc_err(id, -32603, "IPC dispatcher lock poisoned")),
        };
        guard(ipc_method, tx);
    }

    match rx.recv_timeout(REPLY_WAIT_TIMEOUT) {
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

fn handle_rw_pair<R: Read, W: Write, F>(reader: R, mut writer: W, dispatch: Arc<Mutex<F>>)
where
    F: FnMut(IpcMethod, IpcResponder) + Send + 'static,
{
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
        if let Some(resp) = process_json_rpc_line(trimmed, &dispatch) {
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
            lpSecurityAttributes: *const c_void,
        ) -> RawHandle;
        fn ConnectNamedPipe(hNamedPipe: RawHandle, lpOverlapped: *mut c_void) -> i32;
        fn DisconnectNamedPipe(hNamedPipe: RawHandle) -> i32;
        fn FlushFileBuffers(hFile: RawHandle) -> i32;
        fn GetLastError() -> u32;
    }

    pub fn to_wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    pub fn create_instance(wide_name: &[u16]) -> std::io::Result<OwnedHandle> {
        let handle = unsafe {
            CreateNamedPipeW(
                wide_name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                std::ptr::null(),
            )
        };
        if handle as isize == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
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
    let first = win_pipe::create_instance(&wide)
        .with_context(|| format!("creating Windows named pipe at {}", path.display()))?;
    let active = Arc::new(AtomicUsize::new(0));

    let handle = std::thread::Builder::new()
        .name("cadence-ipc".into())
        .spawn(move || {
            let mut next_pipe = Some(first);
            while !shutdown.load(Ordering::SeqCst) {
                let pipe = match next_pipe.take() {
                    Some(p) => p,
                    None => match win_pipe::create_instance(&wide) {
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
                        let raw = pipe.as_raw_handle();
                        let file: std::fs::File = pipe.into();
                        if let Ok(writer) = file.try_clone() {
                            handle_rw_pair(file, writer, dispatch);
                        }
                        win_pipe::finish_instance(raw);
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
    fn server_and_client_round_trip_and_cleanup_stale_socket() {
        let dir = temp_dir("roundtrip");
        let sock = dir.join("ctl.sock");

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
