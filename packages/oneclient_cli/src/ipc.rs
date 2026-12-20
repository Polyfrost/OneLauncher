use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{Notify, watch};
use tokio_util::task::TaskTracker;

use crate::{Command, Output, Reply};

const IO_TIMEOUT: Duration = Duration::from_secs(3);
const CLAIM_ATTEMPTS: usize = 3;
const TAKEN_BACKOFF: Duration = Duration::from_millis(100);
const MAX_REQUEST: u64 = 1 << 20;
const DIFFERENT_VERSION: &str = "the running OneClient is a different version, restart it";
const BUSY: &str = "OneClient is busy running a command line task, try again once it finishes";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IpcCommand {
    Launch(String),
    ImportShare(String),
    /// Applies an installed launcher theme requested by the in-game client.
    Theme(#[serde(deserialize_with = "theme_id")] String),
    Focus,
    Close,
    Logs,
    Stop,
    Quit,
    Refresh,
    CheckUpdate,
    DeclineTerms,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Request {
    Window(IpcCommand),
    Start(IpcCommand),
    #[serde(serialize_with = "versioned", deserialize_with = "same_version")]
    Run(Command),
}

fn theme_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let id = String::deserialize(deserializer)?;
    // A custom theme's id is its file name, so it can hold spaces, capitals or any script
    if !id.is_empty()
        && id.len() <= 255
        && !id.contains(|c: char| c.is_control() || matches!(c, '/' | '\\'))
    {
        Ok(id)
    } else {
        Err(D::Error::custom("invalid OneClient theme id"))
    }
}

fn versioned<S: Serializer>(command: &Command, serializer: S) -> Result<S::Ok, S::Error> {
    (env!("CARGO_PKG_VERSION"), command).serialize(serializer)
}

fn same_version<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Command, D::Error> {
    let (version, command) = <(String, Command)>::deserialize(deserializer)?;
    if version == env!("CARGO_PKG_VERSION") {
        Ok(command)
    } else {
        Err(D::Error::custom(DIFFERENT_VERSION))
    }
}

#[derive(Debug)]
pub enum Incoming {
    Window(IpcCommand),
    Run(Command, Output),
}

pub enum Claim {
    Primary(Listener),
    Forwarded(i32),
    Busy,
    Solo(String),
}

enum Exchange {
    Done(i32),
    Released,
    Gone,
}

pub async fn claim(request: &Request, mut on_reply: impl FnMut(Reply)) -> Claim {
    let mut taken = 0;
    let mut released = 0;
    loop {
        match ask(request, &mut on_reply).await {
            Exchange::Done(code) => return Claim::Forwarded(code),
            // The owner lets go before it answers, so the next ask binds or
            // finds a new owner, an endpoint that keeps releasing is not
            // waited on forever
            Exchange::Released => {
                released += 1;
                if released == CLAIM_ATTEMPTS {
                    return Claim::Busy;
                }
                continue;
            }
            Exchange::Gone => {}
        }

        match imp::bind().await {
            Ok(listener) => return Claim::Primary(listener),
            Err(BindError::Taken) => {
                taken += 1;
                if taken == CLAIM_ATTEMPTS {
                    return Claim::Busy;
                }
                // Long enough for an owner that just let go to close its end
                tokio::time::sleep(TAKEN_BACKOFF).await;
            }
            Err(BindError::Io(err)) => return Claim::Solo(err.to_string()),
        }
    }
}

pub async fn forward(request: &Request, on_reply: &mut impl FnMut(Reply)) -> Option<i32> {
    match ask(request, on_reply).await {
        Exchange::Done(code) => Some(code),
        Exchange::Released | Exchange::Gone => None,
    }
}

async fn ask(request: &Request, on_reply: &mut impl FnMut(Reply)) -> Exchange {
    match imp::connect().await {
        Some(stream) => exchange(stream, request, on_reply).await,
        None => Exchange::Gone,
    }
}

static WINDING_DOWN: AtomicBool = AtomicBool::new(false);
static HOLDING: AtomicBool = AtomicBool::new(false);
static HANDOVER: AtomicBool = AtomicBool::new(false);
static RELEASE: Notify = Notify::const_new();

#[must_use]
pub fn winding_down() -> bool {
    WINDING_DOWN.load(Ordering::Acquire)
}

pub fn hold() {
    HOLDING.store(true, Ordering::Release);
}

pub fn allow_handover() {
    HANDOVER.store(true, Ordering::Release);
}

fn listening() -> &'static watch::Sender<bool> {
    static LISTENING: OnceLock<watch::Sender<bool>> = OnceLock::new();
    LISTENING.get_or_init(|| watch::Sender::new(false))
}

pub async fn release() {
    WINDING_DOWN.store(true, Ordering::Release);
    if *listening().borrow() {
        RELEASE.notify_one();
    }
    let _ = listening().subscribe().wait_for(|on| !on).await;
}

fn handlers() -> &'static TaskTracker {
    static HANDLERS: OnceLock<TaskTracker> = OnceLock::new();
    HANDLERS.get_or_init(TaskTracker::new)
}

pub async fn settle() {
    handlers().close();
    handlers().wait().await;
}

static QUEUE: OnceLock<UnboundedSender<Incoming>> = OnceLock::new();
static INBOX: Mutex<Option<UnboundedReceiver<Incoming>>> = Mutex::new(None);

fn queue() -> &'static UnboundedSender<Incoming> {
    QUEUE.get_or_init(|| {
        let (commands, incoming) = unbounded_channel();
        *INBOX.lock().unwrap_or_else(PoisonError::into_inner) = Some(incoming);
        commands
    })
}

pub fn send(command: IpcCommand) {
    let _ = queue().send(Incoming::Window(command));
}

/// The accept loop runs off the UI thread so a stalled client cannot hold up
/// the next shortcut launch
pub fn listen(listener: Listener, windowed: bool) {
    listening().send_replace(true);
    tokio::spawn(async move {
        imp::serve(listener, queue().clone(), windowed).await;
        listening().send_replace(false);
    });
}

#[must_use]
pub fn take_inbox() -> Option<UnboundedReceiver<Incoming>> {
    queue();
    INBOX.lock().unwrap_or_else(PoisonError::into_inner).take()
}

enum BindError {
    Taken,
    Io(std::io::Error),
}

async fn write_reply<S: AsyncWrite + Unpin>(stream: &mut S, reply: &Reply) -> bool {
    matches!(
        tokio::time::timeout(IO_TIMEOUT, send_reply(stream, reply)).await,
        Ok(true)
    )
}

async fn stream_reply<S: AsyncWrite + Unpin>(stream: &mut S, reply: &Reply) -> bool {
    let stalled_while_closing = async {
        loop {
            tokio::time::sleep(IO_TIMEOUT).await;
            if winding_down() {
                break;
            }
        }
    };
    tokio::select! {
        sent = send_reply(stream, reply) => sent,
        () = stalled_while_closing => false,
    }
}

async fn send_reply<S: AsyncWrite + Unpin>(stream: &mut S, reply: &Reply) -> bool {
    let Ok(mut line) = serde_json::to_string(reply) else {
        return false;
    };
    line.push('\n');
    stream.write_all(line.as_bytes()).await.is_ok() && stream.flush().await.is_ok()
}

async fn handle<S>(stream: S, commands: &UnboundedSender<Incoming>, windowed: bool)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut stream = BufReader::new(stream);
    let mut line = String::new();

    let read = tokio::time::timeout(
        IO_TIMEOUT,
        (&mut stream).take(MAX_REQUEST).read_line(&mut line),
    )
    .await;
    if !matches!(read, Ok(Ok(n)) if n > 0) {
        return;
    }

    let refuse = |message: &str| [Reply::Err(message.to_string()), Reply::Exit(1)];
    let replies = match serde_json::from_str::<Request>(&line) {
        Err(_) => refuse(DIFFERENT_VERSION).to_vec(),
        Ok(Request::Start(_) | Request::Run(_)) if HOLDING.load(Ordering::Acquire) => {
            refuse("OneClient's database is being recovered, try again once that finishes").to_vec()
        }
        Ok(Request::Start(_))
            if !windowed && (HANDOVER.load(Ordering::Acquire) || winding_down()) =>
        {
            release().await;
            vec![Reply::Released]
        }
        Ok(Request::Window(_) | Request::Start(_)) if !windowed => refuse(BUSY).to_vec(),
        Ok(Request::Window(command) | Request::Start(command)) => {
            match commands.send(Incoming::Window(command)) {
                Ok(()) => vec![Reply::Exit(0)],
                Err(_) => refuse("the launcher is shutting down").to_vec(),
            }
        }
        Ok(Request::Run(command)) => {
            let (output, mut replies) = Output::channel();
            if commands.send(Incoming::Run(command, output)).is_err() {
                refuse("the launcher is shutting down").to_vec()
            } else {
                let (mut reader, mut writer) = tokio::io::split(stream);
                let mut probe = [0u8; 1];
                loop {
                    tokio::select! {
                        reply = replies.recv() => {
                            let reply = reply.unwrap_or(Reply::Exit(1));
                            let done = matches!(reply, Reply::Exit(_));
                            if !stream_reply(&mut writer, &reply).await || done {
                                return;
                            }
                        }
                        read = reader.read(&mut probe) => {
                            if matches!(read, Ok(0) | Err(_)) {
                                return;
                            }
                        }
                    }
                }
            }
        }
    };

    for reply in &replies {
        if !write_reply(&mut stream, reply).await {
            return;
        }
    }
}

async fn exchange<S>(stream: S, request: &Request, on_reply: &mut impl FnMut(Reply)) -> Exchange
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut stream = BufReader::new(stream);
    let Ok(mut line) = serde_json::to_string(request) else {
        return Exchange::Gone;
    };
    line.push('\n');

    let wrote = tokio::time::timeout(IO_TIMEOUT, async {
        stream.write_all(line.as_bytes()).await?;
        stream.flush().await
    })
    .await;
    if !matches!(wrote, Ok(Ok(()))) {
        return Exchange::Gone;
    }

    let patient = matches!(request, Request::Run(_));
    loop {
        let mut reply = String::new();
        let read = stream.read_line(&mut reply);
        let read = if patient {
            Ok(read.await)
        } else {
            tokio::time::timeout(IO_TIMEOUT, read).await
        };
        if !matches!(read, Ok(Ok(n)) if n > 0) {
            if patient {
                on_reply(Reply::Err(
                    "OneClient closed before the command finished, check what it changed before running it again"
                        .to_string(),
                ));
                return Exchange::Done(1);
            }
            return Exchange::Gone;
        }

        match serde_json::from_str::<Reply>(&reply) {
            Ok(Reply::Exit(code)) => return Exchange::Done(code),
            Ok(Reply::Released) => return Exchange::Released,
            Ok(reply) => on_reply(reply),
            Err(_) => {
                on_reply(Reply::Err(DIFFERENT_VERSION.to_string()));
                return Exchange::Done(1);
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::{BindError, Incoming, handle};
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use std::time::Duration;
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use tokio::sync::mpsc::UnboundedSender;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    #[cfg(not(debug_assertions))]
    const ENDPOINT: &str = r"\\.\pipe\org.polyfrost.OneClient.ipc";
    #[cfg(debug_assertions)]
    const ENDPOINT: &str = r"\\.\pipe\org.polyfrost.OneClient-dev.ipc";

    pub(super) fn endpoint() -> &'static str {
        static NAME: OnceLock<String> = OnceLock::new();
        NAME.get_or_init(|| {
            let user = current_sid()
                .or_else(|| std::env::var("USERNAME").ok())
                .unwrap_or_default();
            format!("{ENDPOINT}-{user}")
        })
    }

    fn current_sid() -> Option<String> {
        let token = token_user(unsafe { GetCurrentProcess() })?;
        let sid = unsafe { (*token.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let mut text = std::ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(sid, &raw mut text) } == 0 {
            return None;
        }
        let len = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
        let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
        unsafe { LocalFree(text.cast()) };
        Some(sid)
    }

    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_PIPE_BUSY: i32 = 231;

    const BUSY_RETRIES: usize = 5;
    const BUSY_BACKOFF: Duration = Duration::from_millis(60);

    pub struct Listener {
        server: NamedPipeServer,
    }

    fn legacy_endpoint_open() -> bool {
        match ClientOptions::new().open(ENDPOINT) {
            Ok(_) => true,
            Err(err) => err.raw_os_error() == Some(ERROR_PIPE_BUSY),
        }
    }

    pub async fn bind() -> Result<Listener, BindError> {
        if legacy_endpoint_open() {
            return Err(BindError::Taken);
        }
        match ServerOptions::new()
            .first_pipe_instance(true)
            .create(endpoint())
        {
            Ok(server) => Ok(Listener { server }),
            Err(err) if err.raw_os_error() == Some(ERROR_ACCESS_DENIED) => Err(BindError::Taken),
            Err(err) => Err(BindError::Io(err)),
        }
    }

    pub async fn connect() -> Option<NamedPipeClient> {
        for _ in 0..BUSY_RETRIES {
            match ClientOptions::new().open(endpoint()) {
                Ok(client) if served_by_current_user(&client) => return Some(client),
                Ok(_) => {
                    tracing::error!(
                        "{} is held by a process of another user, not forwarding to it",
                        endpoint()
                    );
                    return None;
                }
                Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(BUSY_BACKOFF).await;
                }
                Err(_) => return None,
            }
        }
        None
    }

    fn served_by_current_user(client: &NamedPipeClient) -> bool {
        let mut pid = 0;
        if unsafe { GetNamedPipeServerProcessId(client.as_raw_handle(), &raw mut pid) } == 0 {
            return false;
        }
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return false;
        }
        let server = token_user(process);
        unsafe { CloseHandle(process) };
        let current = token_user(unsafe { GetCurrentProcess() });
        match (server, current) {
            (Some(server), Some(current)) => unsafe {
                let server = (*server.as_ptr().cast::<TOKEN_USER>()).User.Sid;
                let current = (*current.as_ptr().cast::<TOKEN_USER>()).User.Sid;
                EqualSid(server, current) != 0
            },
            _ => false,
        }
    }

    fn token_user(process: HANDLE) -> Option<Vec<u64>> {
        let mut token: HANDLE = std::ptr::null_mut();
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) } == 0 {
            return None;
        }
        let mut len = 0;
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &raw mut len) };
        let mut buffer = vec![0u64; (len as usize).div_ceil(8)];
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                len,
                &raw mut len,
            )
        };
        unsafe { CloseHandle(token) };
        (ok != 0 && len > 0).then_some(buffer)
    }

    /// Retried until it works or the process lets go of the pipe, giving up
    /// would leave the next CLI or second launch running beside this one
    async fn next_instance() -> Option<NamedPipeServer> {
        let mut wait = Duration::from_millis(50);
        loop {
            match ServerOptions::new().create(endpoint()) {
                Ok(server) => return Some(server),
                Err(err) => {
                    tracing::warn!(error = %err, "could not open another IPC pipe instance, retrying");
                }
            }
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = super::RELEASE.notified() => return None,
            }
            wait = (wait * 2).min(Duration::from_secs(1));
        }
    }

    pub async fn serve(listener: Listener, commands: UnboundedSender<Incoming>, windowed: bool) {
        let mut server = listener.server;

        loop {
            tokio::select! {
                connected = server.connect() => {
                    if connected.is_err() {
                        match next_instance().await {
                            Some(fresh) => server = fresh,
                            None => return,
                        }
                        continue;
                    }
                }
                () = super::RELEASE.notified() => return,
            }

            let Some(next) = next_instance().await else {
                return;
            };
            let connected = std::mem::replace(&mut server, next);

            let commands = commands.clone();
            super::handlers().spawn(async move { handle(connected, &commands, windowed).await });
        }
    }
}

#[cfg(unix)]
mod imp {
    use super::{BindError, Incoming, handle};
    use std::fs::File;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use tokio::net::{UnixListener, UnixStream};
    use tokio::sync::mpsc::UnboundedSender;

    fn endpoint() -> Option<PathBuf> {
        oneclient_common::paths::ipc_socket().ok()
    }

    pub struct Listener {
        listener: UnixListener,
        path: PathBuf,
        inode: u64,
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _lock = locked(&self.path);
            if std::fs::metadata(&self.path).is_ok_and(|meta| meta.ino() == self.inode) {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

    fn locked(path: &Path) -> std::io::Result<File> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_file_name(oneclient_common::paths::IPC_LOCK))?;
        lock.lock()?;
        Ok(lock)
    }

    pub async fn bind() -> Result<Listener, BindError> {
        let Some(path) = endpoint() else {
            return Err(BindError::Io(std::io::Error::other("no data directory")));
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(BindError::Io)?;
        }

        let _lock = locked(&path).map_err(BindError::Io)?;
        match bound(&path) {
            Ok(listener) => Ok(listener),
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
                if std::os::unix::net::UnixStream::connect(&path).is_ok() {
                    return Err(BindError::Taken);
                }
                let _ = std::fs::remove_file(&path);
                bound(&path).map_err(BindError::Io)
            }
            Err(err) => Err(BindError::Io(err)),
        }
    }

    /// The launcher directory is not private, so the endpoint itself has to
    /// keep other local users from sending a launch of their choosing
    fn bound(path: &Path) -> std::io::Result<Listener> {
        let listener = UnixListener::bind(path)?;
        polyio::set_owner_only(path)?;

        Ok(Listener {
            listener,
            path: path.to_path_buf(),
            inode: std::fs::metadata(path)?.ino(),
        })
    }

    pub async fn connect() -> Option<UnixStream> {
        UnixStream::connect(endpoint()?).await.ok()
    }

    pub async fn serve(listener: Listener, commands: UnboundedSender<Incoming>, windowed: bool) {
        loop {
            let accepted = tokio::select! {
                accepted = listener.listener.accept() => accepted,
                () = super::RELEASE.notified() => return,
            };
            match accepted {
                Ok((stream, _)) => {
                    let commands = commands.clone();
                    super::handlers()
                        .spawn(async move { handle(stream, &commands, windowed).await });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }
}

pub use imp::Listener;

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(request: Request) -> Request {
        serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap()
    }

    #[test]
    fn a_valid_theme_uses_the_shared_window_protocol() {
        for theme in ["system:polyglass-dark", "Night Sky"] {
            let request = Request::Window(IpcCommand::Theme(theme.into()));
            assert!(
                matches!(round_trip(request), Request::Window(IpcCommand::Theme(id)) if id == theme)
            );
        }
        let bad = Request::Window(IpcCommand::Theme("../dark".into()));
        assert!(serde_json::from_str::<Request>(&serde_json::to_string(&bad).unwrap()).is_err());
    }

    #[test]
    fn focus_survives_the_wire() {
        assert!(matches!(
            round_trip(Request::Window(IpcCommand::Focus)),
            Request::Window(IpcCommand::Focus)
        ));
    }

    #[test]
    fn a_folder_with_spaces_is_not_split() {
        let folder = "My Pack (1.8.9)".to_string();
        assert!(matches!(
            round_trip(Request::Window(IpcCommand::Launch(folder.clone()))),
            Request::Window(IpcCommand::Launch(got)) if got == folder
        ));
    }

    #[test]
    fn junk_decodes_to_nothing() {
        assert!(serde_json::from_str::<Request>("").is_err());
        assert!(serde_json::from_str::<Request>("LAUNCH pack").is_err());
        assert!(serde_json::from_str::<Request>("RESTART").is_err());
    }

    static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn reset(holding: bool, handover: bool) {
        WINDING_DOWN.store(false, Ordering::Release);
        HOLDING.store(holding, Ordering::Release);
        HANDOVER.store(handover, Ordering::Release);
    }

    async fn talk(line: &str) -> Vec<Reply> {
        let (mut client, server) = tokio::io::duplex(1024);
        let (commands, _incoming) = unbounded_channel();
        let served = tokio::spawn(async move { handle(server, &commands, false).await });
        client.write_all(line.as_bytes()).await.unwrap();
        let mut text = String::new();
        client.read_to_string(&mut text).await.unwrap();
        served.await.unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn start() -> String {
        serde_json::to_string(&Request::Start(IpcCommand::Focus)).unwrap() + "\n"
    }

    #[tokio::test]
    async fn an_idle_headless_process_hands_over_on_start() {
        let _serial = SERIAL.lock().await;
        reset(false, true);
        assert_eq!(talk(&start()).await, vec![Reply::Released]);
        assert!(winding_down());
    }

    #[tokio::test]
    async fn start_is_refused_while_a_command_runs() {
        let _serial = SERIAL.lock().await;
        reset(false, false);
        assert_eq!(
            talk(&start()).await,
            vec![Reply::Err(BUSY.to_string()), Reply::Exit(1)]
        );
        assert!(!winding_down());
    }

    #[tokio::test]
    async fn start_is_refused_while_the_database_is_recovered() {
        let _serial = SERIAL.lock().await;
        reset(true, true);
        let replies = talk(&start()).await;
        assert!(
            matches!(&replies[..], [Reply::Err(message), Reply::Exit(1)] if message.contains("recovered"))
        );
        assert!(!winding_down());
    }

    #[tokio::test]
    async fn a_run_from_another_version_is_refused() {
        let _serial = SERIAL.lock().await;
        reset(false, false);
        let refused = vec![Reply::Err(DIFFERENT_VERSION.to_string()), Reply::Exit(1)];
        assert_eq!(talk("{\"Run\":\"Info\"}\n").await, refused);
        assert_eq!(talk("{\"Run\":[\"0.0.0-old\",\"Info\"]}\n").await, refused);
    }

    #[cfg(windows)]
    #[test]
    fn the_pipe_belongs_to_the_current_user() {
        assert!(imp::endpoint().contains("-S-1-"));
    }

    #[tokio::test]
    async fn junk_is_answered_with_the_version_message() {
        let _serial = SERIAL.lock().await;
        reset(false, false);
        assert_eq!(
            talk("LAUNCH pack\n").await,
            vec![Reply::Err(DIFFERENT_VERSION.to_string()), Reply::Exit(1)]
        );
    }

    async fn run_with(answer: impl FnOnce(Output) + Send + 'static) -> Vec<Reply> {
        let (mut client, server) = tokio::io::duplex(1024);
        let (commands, mut incoming) = unbounded_channel();
        let served = tokio::spawn(async move { handle(server, &commands, false).await });
        let line = serde_json::to_string(&Request::Run(Command::Info)).unwrap() + "\n";
        client.write_all(line.as_bytes()).await.unwrap();
        match incoming.recv().await {
            Some(Incoming::Run(_, output)) => answer(output),
            _ => panic!("the command was not handed to the runner"),
        }
        let mut text = String::new();
        client.read_to_string(&mut text).await.unwrap();
        served.await.unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn a_run_streams_its_output_until_the_exit_code() {
        let _serial = SERIAL.lock().await;
        reset(false, false);
        let replies = run_with(|out| {
            out.line("one");
            out.error("two");
            out.exit(0);
            out.line("after exit");
        })
        .await;
        assert_eq!(
            replies,
            vec![
                Reply::Out("one".to_string()),
                Reply::Err("two".to_string()),
                Reply::Exit(0)
            ]
        );
    }

    #[tokio::test]
    async fn a_run_whose_output_is_dropped_ends_with_a_failure() {
        let _serial = SERIAL.lock().await;
        reset(false, false);
        assert_eq!(run_with(drop).await, vec![Reply::Exit(1)]);
    }

    fn wire(replies: &[Reply]) -> String {
        replies
            .iter()
            .map(|reply| serde_json::to_string(reply).unwrap() + "\n")
            .collect()
    }

    async fn answered(request: Request, server_says: String) -> (Exchange, Vec<Reply>) {
        let (client, mut server) = tokio::io::duplex(1024);
        let serve = tokio::spawn(async move {
            let mut request = String::new();
            BufReader::new(&mut server)
                .read_line(&mut request)
                .await
                .unwrap();
            server.write_all(server_says.as_bytes()).await.unwrap();
        });
        let mut seen = Vec::new();
        let result = exchange(client, &request, &mut |reply| seen.push(reply)).await;
        serve.await.unwrap();
        (result, seen)
    }

    #[tokio::test]
    async fn a_closed_connection_mid_run_is_reported_as_a_failure() {
        let (result, seen) = answered(
            Request::Run(Command::Info),
            wire(&[Reply::Out("hi".to_string())]),
        )
        .await;
        assert!(matches!(result, Exchange::Done(1)));
        assert_eq!(seen[0], Reply::Out("hi".to_string()));
        assert!(matches!(&seen[1], Reply::Err(message) if message.contains("closed before")));
    }

    #[tokio::test]
    async fn a_closed_connection_on_start_means_nobody_is_there() {
        let (result, seen) = answered(Request::Start(IpcCommand::Focus), String::new()).await;
        assert!(matches!(result, Exchange::Gone));
        assert!(seen.is_empty());
    }

    #[tokio::test]
    async fn a_junk_reply_is_reported_as_a_different_version() {
        let (result, seen) = answered(Request::Run(Command::Info), "garbage\n".to_string()).await;
        assert!(matches!(result, Exchange::Done(1)));
        assert_eq!(seen, vec![Reply::Err(DIFFERENT_VERSION.to_string())]);
    }

    #[tokio::test]
    async fn a_released_reply_lets_the_caller_try_again() {
        let (result, _) =
            answered(Request::Start(IpcCommand::Focus), wire(&[Reply::Released])).await;
        assert!(matches!(result, Exchange::Released));
    }
}
