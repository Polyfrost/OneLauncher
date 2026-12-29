#![recursion_limit = "256"]

mod cli;
pub mod ipc;
mod markdown;
mod output;
mod run;
pub mod update;

use std::path::{Path, PathBuf};

use clap::{CommandFactory, FromArgMatches, Parser, ValueEnum};
use oneclient_cluster::logs::LogLevel;
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_content::packages::SearchSort;
use serde::{Deserialize, Serialize};

pub use cli::CliCommand;
pub use output::{Output, Reply};
pub use run::about::TermsCommand;
pub use run::account::AccountCommand;
pub use run::bisect::BisectCommand;
pub use run::bundle::BundleCommand;
pub use run::cluster::{ClusterCommand, CreateArgs, EditArgs, Folder, ListFilter};
pub use run::game::{LaunchArgs, StopArgs};
pub use run::logs::{LogsCommand, ShowLogArgs};
pub use run::modpack::ModpackCommand;
pub use run::package::{PackageBrowse, PackageCommand, SearchArgs};
pub use run::settings::{GameKey, GameSettingsCommand, SettingsCommand};
pub use run::setup::{ImportCommand, SetupArgs, is_set_up, prepare_setup};
pub use run::share::{CloudCommand, CollaboratorCommand, ShareCommand};
pub use run::storage::{RecoveryCommand, StorageCommand, recover};
pub use run::system::{JavaCommand, JavaVendorArg, VersionsArgs};
pub use run::world::{DatapackCommand, ScreenshotCommand, WorldCommand};
pub use run::{Host, run};

#[derive(Debug, Default, Clone, Parser)]
#[command(
    name = "oneclient",
    version,
    about = "Control OneClient from the command line",
    after_help = "Commands run inside OneClient when it is open, and on their own otherwise."
)]
pub struct Cli {
    /// Launch a cluster by its folder name
    #[arg(long, value_name = "FOLDER", allow_hyphen_values = true)]
    pub launch: Option<String>,

    /// Import a shared cluster by its share code
    #[arg(long, value_name = "CODE", allow_hyphen_values = true)]
    pub share: Option<String>,

    /// A oneclient://launch/<folder> or oneclient://share/<code> link
    #[arg(value_name = "URL", hide = true)]
    pub url: Option<String>,

    /// Show launcher logs on stderr, repeat for more detail
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,

    #[command(subcommand)]
    pub command: Option<CliCommand>,
}

impl Cli {
    pub fn parse_lenient(args: impl IntoIterator<Item = String>) -> Self {
        let mut after_flag = false;
        let args = std::iter::once("oneclient".to_string()).chain(args.into_iter().filter(|arg| {
            let keep = after_flag
                || !arg.starts_with('-')
                || matches!(arg.split('=').next(), Some("--launch" | "--share"));
            after_flag = !after_flag && matches!(arg.as_str(), "--launch" | "--share");
            keep
        }));
        Self::command()
            .ignore_errors(true)
            .try_get_matches_from(args)
            .ok()
            .and_then(|matches| Self::from_arg_matches(&matches).ok())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn launch_folder(&self) -> Option<String> {
        self.launch
            .as_deref()
            .and_then(oneclient_protocol::launch_folder)
            .or_else(|| {
                self.url
                    .as_deref()
                    .and_then(oneclient_protocol::parse_launch_url)
            })
    }

    #[must_use]
    pub fn share_code(&self) -> Option<String> {
        self.share
            .as_deref()
            .and_then(oneclient_core::sharing::ShareCode::parse)
            .map(|code| code.as_str().to_string())
            .or_else(|| self.url.as_deref().and_then(parse_share_url))
    }

    #[must_use]
    pub fn window_request(&self) -> ipc::IpcCommand {
        match (self.launch_folder(), self.share_code()) {
            (Some(folder), _) => ipc::IpcCommand::Launch(folder),
            (None, Some(code)) => ipc::IpcCommand::ImportShare(code),
            (None, None) => ipc::IpcCommand::Focus,
        }
    }
}

fn parse_share_url(raw: &str) -> Option<String> {
    let (scheme, _) = raw.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case(oneclient_protocol::SCHEME) {
        return None;
    }
    oneclient_core::sharing::ShareCode::parse(raw).map(|code| code.as_str().to_string())
}

impl Cli {
    /// The command tree, with `<CLUSTER>` in the usage lines below `cluster <CLUSTER> <command>`, which clap leaves out
    #[must_use]
    pub fn full_command() -> clap::Command {
        fn with_cluster(cmd: clap::Command, built: &clap::Command, depth: usize) -> clap::Command {
            let mut cmd = cmd;
            if depth >= 2 {
                let usage = built.clone().render_usage().to_string();
                let usage = usage.trim_start_matches("Usage: ");
                // clap only leaves it out below the first level
                cmd = cmd.override_usage(if usage.contains("<CLUSTER>") {
                    usage.to_string()
                } else {
                    usage.replacen("oneclient cluster ", "oneclient cluster <CLUSTER> ", 1)
                });
            }
            for sub in built
                .get_subcommands()
                .filter(|sub| sub.get_name() != "help")
            {
                cmd = cmd.mut_subcommand(sub.get_name(), |c| with_cluster(c, sub, depth + 1));
            }
            cmd
        }
        let mut built = Self::command();
        built.build();
        let cluster = built
            .find_subcommand("cluster")
            .expect("cluster is a command");
        Self::command().mut_subcommand("cluster", |c| with_cluster(c, cluster, 1))
    }

    #[must_use]
    pub fn parse_full() -> Self {
        Self::from_arg_matches(&Self::full_command().get_matches()).unwrap_or_else(|err| err.exit())
    }
}

#[must_use]
pub fn parse() -> Cli {
    Cli::parse_lenient(std::env::args().skip(1))
}

/// What a command line asks for, after [`cli::CliCommand::lower`]. This is what runs and what goes over IPC.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    /// Set OneClient up for the first time, or finish setting it up
    Setup(SetupArgs),
    /// Bring over game folders from another launcher
    Import(ImportCommand),
    /// Launch a cluster
    Launch(LaunchArgs),
    /// Stop a running game
    Stop(StopArgs),
    /// List running games
    Ps,
    /// Create, inspect and manage clusters
    Cluster(ClusterCommand),
    /// Install, update and repair modpacks
    Modpack(ModpackCommand),
    /// Share clusters by code and sync them to the cloud
    Share(ShareCommand),
    /// Manage the bundles OneClient clusters are built from
    Bundle(BundleCommand),
    /// Manage a cluster's worlds and their data packs
    World(WorldCommand),
    /// Manage a cluster's screenshots
    Screenshot(ScreenshotCommand),
    /// Read and share game logs
    Logs(LogsCommand),
    /// Find, inspect and manage mods, resource packs and shaders
    Package(PackageCommand),
    /// Find the mod causing a problem by turning half of them off each launch
    Bisect(BisectCommand),
    /// Manage Minecraft accounts
    Account(AccountCommand),
    /// Manage Java runtimes
    Java(JavaCommand),
    /// List Minecraft versions, or the loaders for one version
    Versions(VersionsArgs),
    /// Show playtime and session stats, for one cluster or all of them
    Stats { cluster: Option<String> },
    /// Change launcher settings
    Settings(SettingsCommand),
    /// Change the game settings every cluster starts from
    GameSettings(GameSettingsCommand),
    /// Show disk usage, free space and move the data folder
    Storage(StorageCommand),
    /// Restore or reset a damaged database
    Recovery(RecoveryCommand),
    /// Read, accept or decline the terms of service
    Terms { action: Option<TermsCommand> },
    /// Show what changed in the latest OneClient release
    Changelog {
        /// Every release instead of only the latest
        all: bool,
    },
    /// Print version and system details for bug reports
    Info,
    /// Check for a OneClient update
    Update,
    /// Bring the OneClient window to the front
    Focus,
    /// Quit OneClient
    Quit,
}

fn absolute(cwd: &Path, path: &mut PathBuf) {
    if path.is_relative() {
        *path = cwd.join(&*path);
    }
}

fn absolute_all(cwd: &Path, paths: &mut [PathBuf]) {
    for path in paths {
        absolute(cwd, path);
    }
}

fn absolute_source(cwd: &Path, source: &mut String) {
    let path = Path::new(source.as_str());
    if path.is_relative() && cwd.join(path).is_file() {
        *source = cwd.join(path).display().to_string();
    }
}

impl Command {
    pub fn resolve_paths(&mut self, cwd: &Path) {
        match self {
            Self::Setup(args) => args.data_dir.iter_mut().for_each(|p| absolute(cwd, p)),
            Self::Import(ImportCommand::Detect { from }) => {
                from.iter_mut().for_each(|p| absolute(cwd, p));
            }
            Self::Import(ImportCommand::Instance { from, scan, .. }) => {
                from.iter_mut().for_each(|p| absolute(cwd, p));
                absolute_all(cwd, scan);
            }
            Self::Import(ImportCommand::File { path, scan, .. }) => {
                absolute(cwd, path);
                absolute_all(cwd, scan);
            }
            Self::Cluster(ClusterCommand::Create(args)) => {
                args.cover.iter_mut().for_each(|p| absolute(cwd, p));
            }
            Self::Cluster(ClusterCommand::Edit(args)) => {
                args.cover.iter_mut().for_each(|p| absolute(cwd, p));
            }
            Self::Cluster(ClusterCommand::Shortcut { dir, .. }) => {
                dir.iter_mut().for_each(|p| absolute(cwd, p));
            }
            Self::Cluster(ClusterCommand::Export { output, .. }) => {
                absolute(cwd, output.get_or_insert_with(|| cwd.to_path_buf()));
            }
            Self::Modpack(
                ModpackCommand::Install { source, scan, .. }
                | ModpackCommand::Add { source, scan, .. },
            ) => {
                absolute_source(cwd, source);
                absolute_all(cwd, scan);
            }
            Self::Modpack(
                ModpackCommand::Update { scan, .. } | ModpackCommand::Repair { scan, .. },
            ) => absolute_all(cwd, scan),
            Self::Share(ShareCommand::Import { scan, .. }) => absolute_all(cwd, scan),
            Self::Package(PackageCommand::Import { files, .. })
            | Self::World(WorldCommand::Datapack(DatapackCommand::Add { files, .. })) => {
                absolute_all(cwd, files)
            }
            Self::Java(JavaCommand::Add { folder }) => absolute(cwd, folder),
            Self::Storage(StorageCommand::Move { dir, .. }) => {
                dir.iter_mut().for_each(|p| absolute(cwd, p));
            }
            Self::GameSettings(GameSettingsCommand::Set {
                key: GameKey::Java,
                value,
            })
            | Self::Cluster(ClusterCommand::Settings {
                action:
                    Some(GameSettingsCommand::Set {
                        key: GameKey::Java,
                        value,
                    }),
                ..
            }) => absolute_source(cwd, value),
            _ => {}
        }
    }

    #[must_use]
    pub fn mutates(&self) -> bool {
        !matches!(
            self,
            Self::Ps
                | Self::Stats { .. }
                | Self::Versions(_)
                | Self::Recovery(_)
                | Self::Info
                | Self::Update
                | Self::Focus
                | Self::Quit
                | Self::Terms {
                    action: None | Some(TermsCommand::Show)
                }
                | Self::Import(ImportCommand::Detect { .. })
                | Self::Cluster(
                    ClusterCommand::List { .. }
                        | ClusterCommand::Info { .. }
                        | ClusterCommand::Open { .. }
                        | ClusterCommand::Path { .. }
                        | ClusterCommand::Groups
                        | ClusterCommand::SettingFiles { .. }
                        | ClusterCommand::Export { .. }
                        | ClusterCommand::Shortcut { .. }
                        | ClusterCommand::Settings {
                            action: None | Some(GameSettingsCommand::Show),
                            ..
                        }
                        | ClusterCommand::Graphics { backend: None, .. }
                        | ClusterCommand::Migrate { dry_run: true, .. }
                )
                | Self::Modpack(ModpackCommand::Added { .. } | ModpackCommand::Check { .. })
                | Self::Share(
                    ShareCommand::Status { .. }
                        | ShareCommand::Collaborator(CollaboratorCommand::List { .. })
                        | ShareCommand::Cloud(CloudCommand::List)
                )
                | Self::Bundle(
                    BundleCommand::Available { .. }
                        | BundleCommand::List { .. }
                        | BundleCommand::Updates { .. }
                )
                | Self::World(
                    WorldCommand::List { .. }
                        | WorldCommand::Open { .. }
                        | WorldCommand::Datapack(DatapackCommand::List { .. })
                )
                | Self::Screenshot(ScreenshotCommand::List { .. } | ScreenshotCommand::Open { .. })
                | Self::Logs(
                    LogsCommand::List { .. }
                        | LogsCommand::Show(_)
                        | LogsCommand::Follow { .. }
                        | LogsCommand::Upload { .. }
                )
                | Self::Package(
                    PackageCommand::Browse(PackageBrowse::Search(_))
                        | PackageCommand::Browse(PackageBrowse::Categories { .. })
                        | PackageCommand::Browse(PackageBrowse::Info { .. })
                        | PackageCommand::Browse(PackageBrowse::Versions { .. })
                        | PackageCommand::List { .. }
                        | PackageCommand::Browse(PackageBrowse::Changelog { .. })
                        | PackageCommand::Updates { check: false, .. }
                        | PackageCommand::Path { .. }
                )
                | Self::Bisect(BisectCommand::Status { .. })
                | Self::Account(AccountCommand::List)
                | Self::Java(JavaCommand::List | JavaCommand::Available { .. })
                | Self::Settings(SettingsCommand::List { .. } | SettingsCommand::Get { .. })
                | Self::GameSettings(GameSettingsCommand::Show)
                | Self::Storage(StorageCommand::Report { .. } | StorageCommand::Open)
        )
    }

    #[must_use]
    pub fn window_request(&self) -> Option<ipc::IpcCommand> {
        match self {
            Self::Focus => Some(ipc::IpcCommand::Focus),
            Self::Quit => Some(ipc::IpcCommand::Quit),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize, Deserialize)]
pub enum Loader {
    Vanilla,
    Forge,
    Neoforge,
    Quilt,
    Fabric,
    Ornithe,
}

impl From<Loader> for GameLoader {
    fn from(loader: Loader) -> Self {
        match loader {
            Loader::Vanilla => Self::Vanilla,
            Loader::Forge => Self::Forge,
            Loader::Neoforge => Self::NeoForge,
            Loader::Quilt => Self::Quilt,
            Loader::Fabric => Self::Fabric,
            Loader::Ornithe => Self::Ornithe,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize, Deserialize)]
pub enum Provider {
    Modrinth,
    Curseforge,
}

impl From<Provider> for ProviderId {
    fn from(provider: Provider) -> Self {
        match provider {
            Provider::Modrinth => Self::Modrinth,
            Provider::Curseforge => Self::CurseForge,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize, Deserialize)]
pub enum Kind {
    Mod,
    Resourcepack,
    Shader,
    Datapack,
    Modpack,
}

impl From<Kind> for ContentType {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Mod => Self::Mod,
            Kind::Resourcepack => Self::ResourcePack,
            Kind::Shader => Self::Shader,
            Kind::Datapack => Self::DataPack,
            Kind::Modpack => Self::Modpack,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize, Deserialize)]
pub enum Sort {
    Relevance,
    Downloads,
    Newest,
    Updated,
}

impl From<Sort> for SearchSort {
    fn from(sort: Sort) -> Self {
        match sort {
            Sort::Relevance => Self::Relevance,
            Sort::Downloads => Self::Downloads,
            Sort::Newest => Self::Newest,
            Sort::Updated => Self::Updated,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize, Deserialize)]
pub enum Side {
    Client,
    Server,
}

impl From<Side> for oneclient_content::packages::SearchSide {
    fn from(side: Side) -> Self {
        match side {
            Side::Client => Self::Client,
            Side::Server => Self::Server,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Serialize, Deserialize)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl From<Level> for LogLevel {
    fn from(level: Level) -> Self {
        match level {
            Level::Debug => Self::Debug,
            Level::Info => Self::Info,
            Level::Warn => Self::Warn,
            Level::Error => Self::Error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        Cli::parse_lenient(args.iter().map(|s| (*s).to_string()))
    }

    #[test]
    fn launch_folder_may_start_with_a_dash() {
        assert_eq!(
            parse(&["--launch", "-Hypixel"]).launch_folder().as_deref(),
            Some("-Hypixel")
        );
        assert_eq!(
            parse(&["-v", "--launch", "-pack"])
                .launch_folder()
                .as_deref(),
            Some("-pack")
        );
    }

    #[test]
    fn no_arguments_is_an_ordinary_start() {
        assert_eq!(parse(&[]).launch_folder(), None);
    }

    #[test]
    fn both_spellings_carry_the_folder() {
        assert_eq!(
            parse(&["--launch", "fabric-1-20"])
                .launch_folder()
                .as_deref(),
            Some("fabric-1-20")
        );
        assert_eq!(
            parse(&["--launch=fabric-1-20"]).launch_folder().as_deref(),
            Some("fabric-1-20")
        );
    }

    #[test]
    fn a_blank_folder_is_no_request_at_all() {
        assert_eq!(parse(&["--launch", "   "]).launch_folder(), None);
        assert_eq!(parse(&["--launch="]).launch_folder(), None);
        assert_eq!(parse(&["--launch"]).launch_folder(), None);
        assert_eq!(parse(&["--launch", "../pack"]).launch_folder(), None);
    }

    #[test]
    fn spaces_survive_the_round_trip() {
        assert_eq!(
            parse(&["--launch", "My Pack (1.8.9)"])
                .launch_folder()
                .as_deref(),
            Some("My Pack (1.8.9)"),
        );
    }

    #[test]
    fn unknown_flags_are_ignored_not_fatal() {
        assert_eq!(
            parse(&["--bogus", "--launch", "x"])
                .launch_folder()
                .as_deref(),
            Some("x")
        );
    }

    #[test]
    fn a_launch_url_is_accepted_as_a_bare_argument() {
        let url = oneclient_protocol::launch_url("26.1.2 Fabric");
        assert_eq!(
            parse(&[&url]).launch_folder().as_deref(),
            Some("26.1.2 Fabric")
        );
    }

    #[test]
    fn a_share_link_or_flag_carries_the_code() {
        let url = format!("{}://share/abcd-efgh", oneclient_protocol::SCHEME);
        assert_eq!(parse(&[&url]).share_code().as_deref(), Some("ABCDEFGH"));
        assert_eq!(
            parse(&["--share", "ABCD-EFGH"]).share_code().as_deref(),
            Some("ABCDEFGH")
        );
        assert_eq!(
            parse(&["--share=abcdefgh"]).share_code().as_deref(),
            Some("ABCDEFGH")
        );
        assert_eq!(parse(&["--share", "nope"]).share_code(), None);
        assert_eq!(parse(&[&url]).launch_folder(), None);
        assert_eq!(
            parse(&[&url]).window_request(),
            ipc::IpcCommand::ImportShare("ABCDEFGH".into())
        );
    }

    #[test]
    fn a_url_that_is_not_ours_is_not_a_launch() {
        assert_eq!(parse(&["https://polyfrost.org"]).launch_folder(), None);
    }

    #[test]
    fn a_bare_start_asks_only_for_the_window() {
        assert_eq!(parse(&[]).window_request(), ipc::IpcCommand::Focus);
        assert_eq!(
            parse(&["--launch", "pack"]).window_request(),
            ipc::IpcCommand::Launch("pack".into()),
        );
    }

    #[test]
    fn nested_usage_names_the_cluster() {
        let usage = |args: &[&str]| {
            Cli::full_command()
                .try_get_matches_from(args)
                .unwrap_err()
                .to_string()
        };
        assert!(
            usage(&["oneclient", "cluster", "X", "bisect", "start", "--help"])
                .contains("oneclient cluster <CLUSTER> bisect start")
        );
        assert!(
            usage(&[
                "oneclient",
                "cluster",
                "X",
                "world",
                "datapack",
                "add",
                "--bogus"
            ])
            .contains("oneclient cluster <CLUSTER> world datapack add")
        );
        assert!(
            usage(&["oneclient", "cluster", "X", "package", "--help"])
                .contains("oneclient cluster <CLUSTER> package")
        );
        assert!(
            usage(&["oneclient", "cluster", "--help"])
                .contains("oneclient cluster [OPTIONS] <CLUSTER> <COMMAND>")
        );
    }

    #[test]
    fn only_changes_ask_the_app_to_refresh() {
        let command = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("oneclient").chain(args.iter().copied()))
                .unwrap()
                .command
                .unwrap()
                .lower()
        };
        assert!(!command(&["ps"]).mutates());
        assert!(!command(&["clusters", "list"]).mutates());
        assert!(!command(&["cluster", "a", "config"]).mutates());
        assert!(!command(&["cluster", "a", "package", "outdated"]).mutates());
        assert!(command(&["cluster", "a", "package", "outdated", "--check"]).mutates());
        assert!(command(&["cluster", "a", "rm"]).mutates());
        assert!(command(&["cluster", "a", "renderer", "vulkan"]).mutates());
        assert!(command(&["terms", "accept"]).mutates());
    }

    #[test]
    fn importing_from_minecraft_needs_no_files_and_takes_none() {
        let strict = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("oneclient").chain(args.iter().copied()))
        };

        let from_minecraft = strict(&[
            "cluster",
            "c",
            "package",
            "import",
            "--from-minecraft",
            "-k",
            "shader",
        ]);
        assert!(matches!(
            from_minecraft.map(|cli| cli.command.map(CliCommand::lower)),
            Ok(Some(Command::Package(PackageCommand::Import {
                from_minecraft: true,
                ..
            })))
        ));
        assert!(strict(&["cluster", "c", "package", "import"]).is_err());
        assert!(
            strict(&[
                "cluster",
                "c",
                "package",
                "import",
                "a.zip",
                "--from-minecraft"
            ])
            .is_err()
        );
    }
}
