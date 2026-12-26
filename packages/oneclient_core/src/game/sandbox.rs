//! Optional game sandboxing, built on Modrinth's `modrinth-sandbox` crate
//!
//! A sandboxed game can only see the files the launcher hands to it: the Java
//! runtime, libraries, assets, natives, its own instance folder and any extra
//! folders the player allowed. It gets a private HOME and temp dir, and it never
//! sees the real Microsoft access token, only a placeholder that a localhost
//! proxy in the launcher swaps for the real one
//!
//! Lifetime: a sandboxed game is tied to the launcher process. The sandbox
//! kills the game when the launcher exits, and its stdout/stderr are pipes the
//! launcher copies into the usual game log. Because of that, sessions started
//! sandboxed are never re-adopted after a launcher restart (see `reattach`)

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context as _;
use modrinth_sandbox::api::{SandboxApiChild, SandboxApiLauncher, SandboxApiService};
use modrinth_sandbox::minecraft::{MinecraftCommand, setup_minecraft_command};
use modrinth_sandbox::{SandboxArg, SandboxChild, SandboxEnv, SandboxStdio};
use oneclient_common::paths;
use uuid::Uuid;

/// JVM options that `setup_minecraft_command` generates itself. Passing them
/// twice would let the game point at paths outside the sandbox
const MANAGED_JVM_PREFIXES: &[&str] = &[
    "-Djava.library.path=",
    "-Djna.tmpdir=",
    "-Dio.netty.native.workdir=",
    "-Dorg.lwjgl.system.SharedLibraryExtractPath=",
    "-Duser.home=",
    "-Dlog4j.configurationFile=",
];

/// Parses the extra allowed folders a player typed in settings
/// One path per entry, blank entries and relative paths are dropped
pub fn parse_extra_paths(entries: &[String]) -> Vec<PathBuf> {
    entries
        .iter()
        .map(|entry| entry.trim())
        .filter(|entry| !entry.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .collect()
}

/// Splits launch arguments into the classpath and the remaining JVM options
pub fn split_jvm_args(jvm_args: Vec<String>) -> (Vec<PathBuf>, Vec<String>) {
    let mut classpath = Vec::new();
    let mut rest = Vec::new();
    let mut iter = jvm_args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "-cp" || arg == "-classpath" || arg == "--class-path" {
            if let Some(value) = iter.next() {
                classpath.extend(std::env::split_paths(&value));
            }
        } else if MANAGED_JVM_PREFIXES.iter().any(|p| arg.starts_with(p)) {
            continue;
        } else {
            rest.push(arg);
        }
    }
    (classpath, rest)
}

/// Replaces every argument equal to the real token with the placeholder
pub fn swap_token(args: &mut [String], real: &str, placeholder: &str) {
    if real.is_empty() {
        return;
    }
    for arg in args.iter_mut() {
        if arg == real {
            *arg = placeholder.to_owned();
        }
    }
}

/// Parses `KEY=value KEY2=value2` the same way the unsandboxed launch does
pub fn parse_env(launch_env: Option<&str>) -> Vec<(String, String)> {
    launch_env
        .into_iter()
        .flat_map(str::split_whitespace)
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

struct AccountTokens {
    account: Uuid,
    token: Arc<str>,
}

impl SandboxApiLauncher for AccountTokens {
    fn login(&self, uuid: Uuid, token: tokio::sync::oneshot::Sender<Arc<str>>) {
        if uuid == self.account {
            let _ = token.send(self.token.clone());
        }
    }
}

fn free_local_port() -> anyhow::Result<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(listener.local_addr()?.port())
}

pub struct SandboxRequest<'a> {
    pub java_exe: &'a Path,
    pub jvm_args: Vec<String>,
    pub main_class: String,
    pub game_args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub instance_dir: &'a Path,
    pub natives: &'a Path,
    pub assets: &'a Path,
    pub extra_read_write: Vec<PathBuf>,
    pub account: Uuid,
    pub access_token: &'a str,
}

/// A game running inside the sandbox
pub struct SandboxedGame {
    pub child: SandboxChild,
}

/// Must run first thing in `main`. The sandbox relaunches this executable as a
/// small helper, and this call is what makes that copy act as the helper.
/// Returns true when this process was the helper and should exit now
pub fn run_helper() -> bool {
    match modrinth_sandbox::helper::run_default() {
        Ok(was_helper) => was_helper,
        Err(err) => {
            eprintln!("sandbox helper failed: {err:#}");
            true
        }
    }
}

/// Checks that sandboxing can start on this machine. On Linux this is where a
/// missing `bwrap` shows up, so the message is written for the player
pub async fn check_available() -> Result<SandboxEnv, String> {
    SandboxEnv::new()
        .await
        .map_err(|err| unavailable_message(&err))
}

pub fn unavailable_message(err: &anyhow::Error) -> String {
    #[cfg(target_os = "linux")]
    {
        format!(
            "Game sandboxing needs Bubblewrap on Linux. Install the `bubblewrap` package (it provides `bwrap`) or turn off sandboxing for this profile. Details: {err:#}"
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        format!(
            "Game sandboxing could not start. Turn off sandboxing for this profile to launch without it. Details: {err:#}"
        )
    }
}

/// Starts the game inside the sandbox. Output goes to `log_out` and `log_err`
pub async fn spawn(
    env: &SandboxEnv,
    request: SandboxRequest<'_>,
    log_out: std::fs::File,
    log_err: std::fs::File,
) -> anyhow::Result<SandboxedGame> {
    let SandboxRequest {
        java_exe,
        jvm_args,
        main_class,
        mut game_args,
        env: launch_env,
        instance_dir,
        natives,
        assets,
        extra_read_write,
        account,
        access_token,
    } = request;

    let jre_path = java_exe
        .parent()
        .and_then(Path::parent)
        .context("java executable has no runtime folder")?
        .to_path_buf();

    let (classpath, jvm_args) = split_jvm_args(jvm_args);

    let files_dir = paths::data_dir()?.join("sandbox");
    let persistent = files_dir.join("home");
    tokio::fs::create_dir_all(&persistent).await?;
    let launcher_files = files_dir.join("launcher");
    tokio::fs::create_dir_all(&launcher_files).await?;

    let service = SandboxApiService::new(
        free_local_port()?,
        Arc::new(AccountTokens {
            account,
            token: Arc::from(access_token),
        }),
    );
    let api_child: SandboxApiChild = service.start(account);
    swap_token(
        &mut game_args,
        access_token,
        &api_child.get_dummy_access_token(),
    );

    // Everything the game reads outside its instance folder
    let mut read_only = vec![paths::libraries_dir()?, paths::versions_dir()?];
    read_only.extend(
        [paths::packages_cache_dir(), paths::shared_minecraft_dir()]
            .into_iter()
            .flatten(),
    );
    read_only.retain(|dir| dir.exists());

    let mut command = MinecraftCommand::default();
    command.sandbox_api_child = Some(api_child);
    command.jre_path = jre_path;
    command.classpath = classpath;
    command.natives_path = natives.to_path_buf();
    command.assets_path = assets.to_path_buf();
    command.instance_path = instance_dir.to_path_buf();
    command.persistent_dir = Some(persistent);
    command.launcher_files_dir = Some(launcher_files);
    command.read_only_paths = read_only;
    command.read_write_paths = extra_read_write;
    command.jvm_args = jvm_args.into_iter().map(SandboxArg::from).collect();
    command.main_class = SandboxArg::from(main_class);
    command.main_class_args = game_args.into_iter().map(SandboxArg::from).collect();
    command.extra_environment = launch_env
        .into_iter()
        .map(|(k, v)| (SandboxArg::from(k), SandboxArg::from(v)))
        .collect();
    command.stdin = SandboxStdio::Null;
    command.stdout = SandboxStdio::Pipe;
    command.stderr = SandboxStdio::Pipe;

    let sandbox_command = setup_minecraft_command(command)
        .await
        .context("preparing the sandboxed command")?;
    let mut child = env
        .spawn(sandbox_command)
        .await
        .context("starting the game in the sandbox")?;

    if let Some(stdout) = child.stdout.take() {
        pump(stdout, log_out);
    }
    if let Some(stderr) = child.stderr.take() {
        pump(stderr, log_err);
    }

    Ok(SandboxedGame { child })
}

/// Copies a pipe into the game log on its own thread until the game closes it
fn pump(mut pipe: std::io::PipeReader, mut file: std::fs::File) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match std::io::Read::read(&mut pipe, &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if file.write_all(&buf[..n]).is_err() {
                        break;
                    }
                    let _ = file.flush();
                }
            }
        }
    });
}

/// Lines the game log can contain when the sandbox blocked something
pub fn looks_like_sandbox_denial(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("operation not permitted")
        || lower.contains("permission denied")
        || lower.contains("accessdeniedexception")
        || lower.contains("read-only file system")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_pulls_out_classpath_and_managed_options() {
        let args = vec![
            "-Xmx2G".to_owned(),
            "-Djava.library.path=/natives".to_owned(),
            "-cp".to_owned(),
            std::env::join_paths(["/a.jar", "/b.jar"])
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            "-Duser.home=/home/me".to_owned(),
            "-Dfoo=bar".to_owned(),
        ];
        let (classpath, rest) = split_jvm_args(args);
        assert_eq!(
            classpath,
            vec![PathBuf::from("/a.jar"), PathBuf::from("/b.jar")]
        );
        assert_eq!(rest, vec!["-Xmx2G".to_owned(), "-Dfoo=bar".to_owned()]);
    }

    #[test]
    fn extra_paths_drop_blank_and_relative_entries() {
        let entries = vec![
            "  ".to_owned(),
            "relative/dir".to_owned(),
            " /srv/shaders ".to_owned(),
        ];
        assert_eq!(
            parse_extra_paths(&entries),
            vec![PathBuf::from("/srv/shaders")]
        );
    }

    #[test]
    fn token_is_swapped_only_on_exact_match() {
        let mut args = vec![
            "--accessToken".to_owned(),
            "real-token".to_owned(),
            "--other".to_owned(),
            "real-token-suffix".to_owned(),
        ];
        swap_token(&mut args, "real-token", "placeholder");
        assert_eq!(args[1], "placeholder");
        assert_eq!(args[3], "real-token-suffix");
    }

    #[test]
    fn env_pairs_are_parsed() {
        assert_eq!(
            parse_env(Some("A=1 B=two junk")),
            vec![
                ("A".to_owned(), "1".to_owned()),
                ("B".to_owned(), "two".to_owned())
            ]
        );
        assert!(parse_env(None).is_empty());
    }

    #[test]
    fn denial_lines_are_recognised() {
        assert!(looks_like_sandbox_denial(
            "java.nio.file.AccessDeniedException: /home/me/.ssh/id_rsa"
        ));
        assert!(looks_like_sandbox_denial("open failed: Permission denied"));
        assert!(!looks_like_sandbox_denial("Loaded 120 mods"));
    }
}
