use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::cli::Cli;

const IO_TIMEOUT: Duration = Duration::from_secs(3);
const CLAIM_ATTEMPTS: usize = 3;
const REPLY_OK: &str = "OK";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcCommand {
    Launch(String),
    ImportShare(String),
    /// Sent by the in-game client when the player changes its look, so the launcher follows
    Theme(String),
    Focus,
    Close,
    Logs,
    Stop,
    Quit,
}

pub enum Claim {
    Primary(Listener),
    Forwarded,
    Solo(String),
}

impl IpcCommand {
    fn encode(&self) -> String {
        match self {
            Self::Launch(folder) => format!("LAUNCH {folder}"),
            Self::ImportShare(code) => format!("SHARE {code}"),
            Self::Theme(id) => format!("THEME {id}"),
            Self::Focus => "FOCUS".to_string(),
            Self::Close => "CLOSE".to_string(),
            Self::Logs => "LOGS".to_string(),
            Self::Stop => "STOP".to_string(),
            Self::Quit => "QUIT".to_string(),
        }
    }

    fn decode(line: &str) -> Option<Self> {
        let line = line.trim_end_matches(['\r', '\n']);
        if let Some(folder) = line.strip_prefix("LAUNCH ") {
            return crate::protocol::launch_folder(folder).map(Self::Launch);
        }
        if let Some(code) = line.strip_prefix("SHARE ") {
            return oneclient_core::sharing::ShareCode::parse(code)
                .map(|code| Self::ImportShare(code.as_str().to_string()));
        }
        if let Some(id) = line.strip_prefix("THEME ") {
            let id = id.trim();
            return is_theme_id(id).then(|| Self::Theme(id.to_string()));
        }
        match line {
            "FOCUS" => Some(Self::Focus),
            "CLOSE" => Some(Self::Close),
            "LOGS" => Some(Self::Logs),
            "STOP" => Some(Self::Stop),
            "QUIT" => Some(Self::Quit),
            _ => None,
        }
    }
}

/// Theme ids are short slugs like `minecraft-dark` or `system:dark`; anything else is rejected
/// before it can reach the settings file
fn is_theme_id(id: &str) -> bool {
    const MAX_THEME_ID: usize = 64;
    !id.is_empty()
        && id.len() <= MAX_THEME_ID
        && id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b':')
        })
}

#[must_use]
pub fn request_for(cli: &Cli) -> IpcCommand {
    match (&cli.launch, &cli.share) {
        (Some(folder), _) => IpcCommand::Launch(folder.clone()),
        (None, Some(code)) => IpcCommand::ImportShare(code.clone()),
        (None, None) => IpcCommand::Focus,
    }
}

pub async fn claim(cli: &Cli) -> Claim {
    let request = request_for(cli);

    for _ in 0..CLAIM_ATTEMPTS {
        if forward(&request).await {
            return Claim::Forwarded;
        }

        match imp::bind().await {
            Ok(listener) => return Claim::Primary(listener),
            Err(BindError::Taken) => continue,
            Err(BindError::Io(err)) => return Claim::Solo(err.to_string()),
        }
    }

    Claim::Solo(format!("the endpoint changed hands {CLAIM_ATTEMPTS} times"))
}

async fn forward(request: &IpcCommand) -> bool {
    imp::send(&request.encode()).await
}

static QUEUE: OnceLock<UnboundedSender<IpcCommand>> = OnceLock::new();
static INBOX: Mutex<Option<UnboundedReceiver<IpcCommand>>> = Mutex::new(None);

fn queue() -> &'static UnboundedSender<IpcCommand> {
    QUEUE.get_or_init(|| {
        let (commands, incoming) = unbounded_channel();
        *INBOX.lock().unwrap_or_else(PoisonError::into_inner) = Some(incoming);
        commands
    })
}

pub fn send(command: IpcCommand) {
    let _ = queue().send(command);
}

/// The accept loop runs off the UI thread so a stalled client cannot hold up
/// the next shortcut launch
pub fn listen(listener: Listener) {
    tokio::spawn(imp::serve(listener, queue().clone()));
}

#[must_use]
pub fn take_inbox() -> Option<UnboundedReceiver<IpcCommand>> {
    queue();
    INBOX.lock().unwrap_or_else(PoisonError::into_inner).take()
}

enum BindError {
    /// Only Windows reports a held endpoint; the unix path clears a stale
    /// socket and rebinds instead of surfacing this
    #[cfg_attr(not(windows), allow(dead_code))]
    Taken,
    Io(std::io::Error),
}

async fn handle<S>(stream: S, commands: &UnboundedSender<IpcCommand>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut stream = BufReader::new(stream);
    let mut line = String::new();

    let read = tokio::time::timeout(IO_TIMEOUT, stream.read_line(&mut line)).await;
    if !matches!(read, Ok(Ok(n)) if n > 0) {
        return;
    }

    let reply = match IpcCommand::decode(&line) {
        Some(command) => match commands.send(command) {
            Ok(()) => format!("{REPLY_OK}\n"),
            Err(_) => "ERR the launcher is shutting down\n".to_string(),
        },
        None => "ERR unknown request\n".to_string(),
    };

    let _ = tokio::time::timeout(IO_TIMEOUT, stream.write_all(reply.as_bytes())).await;
    let _ = stream.flush().await;
}

async fn exchange<S>(stream: S, request: &str) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut stream = BufReader::new(stream);

    let wrote = tokio::time::timeout(IO_TIMEOUT, async {
        stream.write_all(request.as_bytes()).await?;
        stream.write_all(b"\n").await?;
        stream.flush().await
    })
    .await;
    if !matches!(wrote, Ok(Ok(()))) {
        return false;
    }

    let mut reply = String::new();
    let read = tokio::time::timeout(IO_TIMEOUT, stream.read_line(&mut reply)).await;
    matches!(read, Ok(Ok(n)) if n > 0) && reply.trim_end_matches(['\r', '\n']) == REPLY_OK
}

#[cfg(windows)]
mod imp {
    use super::{BindError, IpcCommand, exchange, handle};
    use std::time::Duration;
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
    use tokio::sync::mpsc::UnboundedSender;

    #[cfg(not(debug_assertions))]
    const ENDPOINT: &str = r"\\.\pipe\org.polyfrost.OneClient.ipc";
    #[cfg(debug_assertions)]
    const ENDPOINT: &str = r"\\.\pipe\org.polyfrost.OneClient-dev.ipc";

    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_PIPE_BUSY: i32 = 231;

    const BUSY_RETRIES: usize = 5;
    const BUSY_BACKOFF: Duration = Duration::from_millis(60);

    pub struct Listener {
        server: NamedPipeServer,
    }

    pub async fn bind() -> Result<Listener, BindError> {
        match ServerOptions::new()
            .first_pipe_instance(true)
            .create(ENDPOINT)
        {
            Ok(server) => Ok(Listener { server }),
            Err(err) if err.raw_os_error() == Some(ERROR_ACCESS_DENIED) => Err(BindError::Taken),
            Err(err) => Err(BindError::Io(err)),
        }
    }

    pub async fn send(request: &str) -> bool {
        for _ in 0..BUSY_RETRIES {
            match ClientOptions::new().open(ENDPOINT) {
                Ok(client) => return exchange(client, request).await,
                Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(BUSY_BACKOFF).await;
                }
                Err(_) => return false,
            }
        }
        false
    }

    pub async fn serve(listener: Listener, commands: UnboundedSender<IpcCommand>) {
        let mut server = listener.server;

        loop {
            if server.connect().await.is_err() {
                return;
            }

            let next = match ServerOptions::new().create(ENDPOINT) {
                Ok(next) => next,
                Err(_) => return,
            };
            let connected = std::mem::replace(&mut server, next);

            let commands = commands.clone();
            tokio::spawn(async move { handle(connected, &commands).await });
        }
    }
}

#[cfg(unix)]
mod imp {
    use super::{BindError, IpcCommand, exchange, handle};
    use std::path::{Path, PathBuf};
    use tokio::net::{UnixListener, UnixStream};
    use tokio::sync::mpsc::UnboundedSender;

    fn endpoint() -> Option<PathBuf> {
        oneclient_common::paths::config_dir()
            .ok()
            .map(|dir| dir.join("ipc.sock"))
    }

    pub struct Listener {
        listener: UnixListener,
        path: PathBuf,
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    pub async fn bind() -> Result<Listener, BindError> {
        let Some(path) = endpoint() else {
            return Err(BindError::Io(std::io::Error::other("no data directory")));
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(BindError::Io)?;
        }

        match bound(&path) {
            Ok(listener) => Ok(listener),
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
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
        })
    }

    pub async fn send(request: &str) -> bool {
        let Some(path) = endpoint() else {
            return false;
        };
        let Ok(stream) = UnixStream::connect(&path).await else {
            return false;
        };
        exchange(stream, request).await
    }

    pub async fn serve(listener: Listener, commands: UnboundedSender<IpcCommand>) {
        loop {
            match listener.listener.accept().await {
                Ok((stream, _)) => {
                    let commands = commands.clone();
                    tokio::spawn(async move { handle(stream, &commands).await });
                }
                Err(_) => return,
            }
        }
    }
}

pub use imp::Listener;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_survives_the_wire() {
        assert_eq!(
            IpcCommand::decode(&IpcCommand::Focus.encode()),
            Some(IpcCommand::Focus)
        );
    }

    #[test]
    fn a_folder_with_spaces_is_not_split() {
        let command = IpcCommand::Launch("My Pack (1.8.9)".into());
        assert_eq!(IpcCommand::decode(&command.encode()), Some(command));
    }

    #[test]
    fn line_endings_are_stripped() {
        assert_eq!(
            IpcCommand::decode("LAUNCH pack\r\n"),
            Some(IpcCommand::Launch("pack".into())),
        );
    }

    #[test]
    fn a_theme_survives_the_wire() {
        for id in [
            "dark",
            "polyglass-light",
            "system:polyglass-dark",
            "minecraft-light",
            "system:minecraft-dark",
        ] {
            let command = IpcCommand::Theme(id.into());
            assert_eq!(IpcCommand::decode(&command.encode()), Some(command));
        }
    }

    #[test]
    fn odd_theme_ids_are_refused() {
        assert_eq!(IpcCommand::decode("THEME"), None);
        assert_eq!(IpcCommand::decode("THEME   "), None);
        assert_eq!(IpcCommand::decode("THEME ../../evil"), None);
        assert_eq!(IpcCommand::decode("THEME Dark Mode"), None);
        assert_eq!(
            IpcCommand::decode(&format!("THEME {}", "a".repeat(65))),
            None
        );
    }

    #[test]
    fn junk_decodes_to_nothing() {
        assert_eq!(IpcCommand::decode(""), None);
        assert_eq!(IpcCommand::decode("LAUNCH"), None);
        assert_eq!(IpcCommand::decode("LAUNCH   "), None);
        assert_eq!(IpcCommand::decode("LAUNCH ../pack"), None);
        assert_eq!(IpcCommand::decode("RESTART"), None);
    }

    #[test]
    fn a_bare_start_asks_only_for_the_window() {
        assert_eq!(request_for(&Cli::default()), IpcCommand::Focus);
        assert_eq!(
            request_for(&Cli {
                launch: Some("pack".into()),
                share: None,
            }),
            IpcCommand::Launch("pack".into()),
        );
    }

    #[test]
    fn a_share_link_is_forwarded_as_a_code() {
        let command = request_for(&Cli {
            launch: None,
            share: Some("ABCDEFGH".into()),
        });
        assert_eq!(command, IpcCommand::ImportShare("ABCDEFGH".into()));
        assert_eq!(IpcCommand::decode(&command.encode()), Some(command));
        assert_eq!(IpcCommand::decode("SHARE nope"), None);
    }
}
