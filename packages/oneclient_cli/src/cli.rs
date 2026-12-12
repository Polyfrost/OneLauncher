//! The grammar people type. It lowers into [`Command`], which the handlers and IPC use.

use std::path::PathBuf;

use clap::{Args, Subcommand};

use crate::run::bundle::BundleCommand;
use crate::run::cluster::{ClusterCommand, CreateArgs, ListFilter};
use crate::run::modpack::ModpackCommand;
use crate::run::package::{PackageBrowse, PackageCommand};
use crate::run::share::{CloudCommand, ShareCommand};
use crate::{
    AccountCommand, BisectCommand, Command, GameSettingsCommand, ImportCommand, JavaCommand,
    LaunchArgs, Loader, LogsCommand, Provider, RecoveryCommand, ScreenshotCommand, SettingsCommand,
    SetupArgs, StopArgs, StorageCommand, TermsCommand, VersionsArgs, WorldCommand,
};

#[derive(Debug, Clone, Subcommand)]
pub enum CliCommand {
    /// Set OneClient up for the first time, or finish setting it up
    Setup(SetupArgs),
    /// Bring in a modpack, a shared cluster or another launcher's game folders
    #[command(subcommand)]
    Import(ImportTarget),
    /// List running games
    Ps,
    /// Commands for every cluster: list, create, shared folder groups
    #[command(subcommand)]
    Clusters(ClustersCommand),
    /// Everything about one cluster: `oneclient cluster <cluster> <command>`
    #[command(visible_alias = "c")]
    Cluster(ClusterScope),
    /// Find mods, resource packs, shaders and data packs, add them with `cluster <c> package add`
    #[command(subcommand, visible_alias = "pkg")]
    Package(PackageBrowse),
    /// Launcher settings, and with `config game` the game settings every cluster starts from
    #[command(subcommand)]
    Config(ConfigCommand),
    /// Clusters synced to the cloud
    #[command(subcommand)]
    Cloud(CloudTop),
    /// The bundles OneClient clusters are built from
    #[command(subcommand)]
    Bundle(BundleTop),
    /// Manage Minecraft accounts
    #[command(subcommand)]
    Account(AccountCommand),
    /// Manage Java runtimes
    #[command(subcommand)]
    Java(JavaCommand),
    /// List Minecraft versions, or the loaders for one version
    Versions(VersionsArgs),
    /// Show playtime and session stats for every cluster
    Stats,
    /// Show disk usage, free space and move the data folder
    #[command(subcommand)]
    Storage(StorageCommand),
    /// Restore or reset a damaged database
    #[command(subcommand)]
    Recovery(RecoveryCommand),
    /// Read, accept or decline the terms of service
    Terms {
        #[command(subcommand)]
        action: Option<TermsCommand>,
    },
    /// Show what changed in the latest OneClient release
    Changelog {
        /// Every release instead of only the latest
        #[arg(long)]
        all: bool,
    },
    /// Print version and system details for bug reports
    Info,
    /// Check for a OneClient update
    SelfUpdate,
    /// Bring the OneClient window to the front
    Focus,
    /// Quit OneClient
    Quit,
}

#[derive(Debug, Clone, Subcommand)]
pub enum ImportTarget {
    /// Install a modpack as a new cluster, from Modrinth, CurseForge or a .mrpack/.zip
    Modpack {
        /// File path, or a project id, slug or link
        source: String,
        #[arg(short, long, value_enum, default_value_t = Provider::Modrinth)]
        provider: Provider,
        /// Version id, the newest when left out
        #[arg(long = "version")]
        version_id: Option<String>,
        /// Name for the new cluster
        #[arg(short, long)]
        name: Option<String>,
        /// Folders to look in for files CurseForge makes you download by hand
        #[arg(long)]
        scan: Vec<PathBuf>,
        /// Install even when the modpack is known to cause problems or has unchecked mods
        #[arg(long)]
        force: bool,
    },
    /// Import a shared cluster by its code or link
    Share {
        code: String,
        /// Name for the new cluster
        #[arg(short, long)]
        name: Option<String>,
        /// Folders to look in for files CurseForge makes you download by hand
        #[arg(long)]
        scan: Vec<PathBuf>,
        /// Install even when the modpack is known to cause problems or has unchecked mods
        #[arg(long)]
        force: bool,
    },
    #[command(flatten)]
    Launcher(ImportCommand),
}

#[derive(Debug, Clone, Subcommand)]
pub enum ClustersCommand {
    /// List clusters
    #[command(visible_alias = "ls")]
    List {
        #[arg(short, long, value_enum, default_value_t = ListFilter::All)]
        filter: ListFilter,
        /// Only clusters with this loader
        #[arg(short, long, value_enum)]
        loader: Option<Loader>,
        #[arg(long)]
        json: bool,
    },
    /// Create a cluster
    Create(CreateArgs),
    /// Launch the most recently played cluster
    Launch {
        #[arg(long, required = true)]
        last: bool,
        #[command(flatten)]
        args: LaunchArgs,
    },
    /// Stop every running game
    Stop {
        #[arg(long, required = true)]
        all: bool,
    },
    /// The named shared folder groups
    #[command(subcommand)]
    Group(GroupCommand),
}

#[derive(Debug, Clone, Subcommand)]
pub enum GroupCommand {
    /// List the named shared folder groups
    #[command(visible_alias = "ls")]
    List,
    /// Delete a shared folder group no cluster uses, with its worlds and settings
    #[command(name = "rm", visible_alias = "remove")]
    Remove {
        group: String,
        /// Do not ask for confirmation
        #[arg(short, long)]
        yes: bool,
    },
}

#[derive(Debug, Clone, Args)]
pub struct ClusterScope {
    /// Cluster id, folder name or name
    pub cluster: String,
    #[command(subcommand)]
    pub command: Scoped,
}

#[derive(Debug, Clone, Subcommand)]
pub enum Scoped {
    #[command(flatten)]
    Cluster(ClusterCommand),
    /// Launch the cluster
    Launch(LaunchArgs),
    /// Stop the cluster's game
    Stop,
    /// Show the cluster's playtime and sessions
    Stats,
    /// The cluster's mods, resource packs, shaders and data packs
    #[command(subcommand, visible_alias = "pkg")]
    Package(PackageCommand),
    /// Modpacks the cluster comes from or has on top
    #[command(subcommand, visible_alias = "mp")]
    Modpack(ModpackCommand),
    /// The bundles the cluster is built from
    #[command(subcommand)]
    Bundle(BundleCommand),
    /// The cluster's worlds and their data packs
    #[command(subcommand)]
    World(WorldCommand),
    /// The cluster's screenshots
    #[command(subcommand)]
    Screenshot(ScreenshotCommand),
    /// The cluster's logs and crash reports
    #[command(subcommand)]
    Log(LogsCommand),
    /// Share the cluster by code and sync it to the cloud
    #[command(subcommand)]
    Share(ShareCommand),
    /// Find the mod causing a problem by turning half of them off each launch
    #[command(subcommand)]
    Bisect(BisectCommand),
}

#[derive(Debug, Clone, Subcommand)]
pub enum ConfigCommand {
    #[command(flatten)]
    Launcher(SettingsCommand),
    /// The game settings every cluster starts from
    #[command(subcommand)]
    Game(GameSettingsCommand),
}

#[derive(Debug, Clone, Subcommand)]
pub enum CloudTop {
    /// List the clusters synced to the cloud
    #[command(visible_alias = "ls")]
    List,
    /// Sync every cluster now and bring in new ones from your other computers
    Sync,
}

#[derive(Debug, Clone, Subcommand)]
pub enum BundleTop {
    /// Fetch the newest bundle catalog and set up the clusters it adds
    Sync,
    /// List the bundles offered for a Minecraft version and loader
    Available {
        #[arg(short = 'V', long = "version")]
        mc_version: String,
        #[arg(short, long, value_enum, default_value_t = Loader::Fabric)]
        loader: Loader,
    },
}

impl CliCommand {
    #[must_use]
    pub fn lower(self) -> Command {
        match self {
            Self::Setup(args) => Command::Setup(args),
            Self::Import(ImportTarget::Modpack {
                source,
                provider,
                version_id,
                name,
                scan,
                force,
            }) => Command::Modpack(ModpackCommand::Install {
                source,
                provider,
                version_id,
                name,
                scan,
                force,
            }),
            Self::Import(ImportTarget::Share {
                code,
                name,
                scan,
                force,
            }) => Command::Share(ShareCommand::Import {
                code,
                name,
                scan,
                force,
            }),
            Self::Import(ImportTarget::Launcher(command)) => Command::Import(command),
            Self::Ps => Command::Ps,
            Self::Clusters(command) => match command {
                ClustersCommand::List {
                    filter,
                    loader,
                    json,
                } => Command::Cluster(ClusterCommand::List {
                    filter,
                    loader,
                    json,
                }),
                ClustersCommand::Create(args) => Command::Cluster(ClusterCommand::Create(args)),
                ClustersCommand::Launch { args, .. } => Command::Launch(LaunchArgs {
                    cluster: None,
                    last: true,
                    ..args
                }),
                ClustersCommand::Stop { .. } => Command::Stop(StopArgs {
                    cluster: None,
                    all: true,
                }),
                ClustersCommand::Group(GroupCommand::List) => {
                    Command::Cluster(ClusterCommand::Groups)
                }
                ClustersCommand::Group(GroupCommand::Remove { group, yes }) => {
                    Command::Cluster(ClusterCommand::DeleteGroup { group, yes })
                }
            },
            Self::Cluster(ClusterScope { cluster, command }) => {
                let command = match command {
                    Scoped::Cluster(c) => Command::Cluster(c),
                    Scoped::Launch(args) => Command::Launch(args),
                    Scoped::Stop => Command::Stop(StopArgs {
                        cluster: None,
                        all: false,
                    }),
                    Scoped::Stats => Command::Stats { cluster: None },
                    Scoped::Package(c) => Command::Package(c),
                    Scoped::Modpack(c) => Command::Modpack(c),
                    Scoped::Bundle(c) => Command::Bundle(c),
                    Scoped::World(c) => Command::World(c),
                    Scoped::Screenshot(c) => Command::Screenshot(c),
                    Scoped::Log(c) => Command::Logs(c),
                    Scoped::Share(c) => Command::Share(c),
                    Scoped::Bisect(c) => Command::Bisect(c),
                };
                with_cluster(command, &cluster)
            }
            Self::Package(browse) => Command::Package(PackageCommand::Browse(browse)),
            Self::Config(ConfigCommand::Launcher(c)) => Command::Settings(c),
            Self::Config(ConfigCommand::Game(c)) => Command::GameSettings(c),
            Self::Cloud(CloudTop::List) => Command::Share(ShareCommand::Cloud(CloudCommand::List)),
            Self::Cloud(CloudTop::Sync) => {
                Command::Share(ShareCommand::Cloud(CloudCommand::Sync { cluster: None }))
            }
            Self::Bundle(BundleTop::Sync) => Command::Bundle(BundleCommand::Sync),
            Self::Bundle(BundleTop::Available { mc_version, loader }) => {
                Command::Bundle(BundleCommand::Available { mc_version, loader })
            }
            Self::Account(c) => Command::Account(c),
            Self::Java(c) => Command::Java(c),
            Self::Versions(args) => Command::Versions(args),
            Self::Stats => Command::Stats { cluster: None },
            Self::Storage(c) => Command::Storage(c),
            Self::Recovery(c) => Command::Recovery(c),
            Self::Terms { action } => Command::Terms { action },
            Self::Changelog { all } => Command::Changelog { all },
            Self::Info => Command::Info,
            Self::SelfUpdate => Command::Update,
            Self::Focus => Command::Focus,
            Self::Quit => Command::Quit,
        }
    }
}

/// Scoped commands leave their `cluster` fields empty (`#[arg(skip)]`), this fills every one of them.
/// ponytail: goes through serde instead of a match arm per variant, a `cluster` field that is
/// typed by the user and left empty would be filled too, none of the scoped commands has one.
fn with_cluster(command: Command, cluster: &str) -> Command {
    fn fill(value: &mut serde_json::Value, cluster: &str) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map.iter_mut() {
                    if key == "cluster" && (value.is_null() || value.as_str() == Some("")) {
                        *value = cluster.into();
                    } else {
                        fill(value, cluster);
                    }
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(|v| fill(v, cluster)),
            _ => {}
        }
    }
    let mut value = serde_json::to_value(&command).expect("commands serialize");
    fill(&mut value, cluster);
    serde_json::from_value(value).expect("filling a string field keeps the shape")
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::Cli;

    fn lower(args: &[&str]) -> Command {
        let cli = Cli::try_parse_from(std::iter::once("oneclient").chain(args.iter().copied()))
            .unwrap_or_else(|err| panic!("{args:?}: {err}"));
        cli.command.expect("a command").lower()
    }

    fn lowered_json(args: &[&str]) -> String {
        serde_json::to_string(&lower(args)).unwrap()
    }

    #[test]
    fn every_scoped_command_gets_the_cluster() {
        for args in [
            &["cluster", "PvP", "info"][..],
            &["cluster", "PvP", "rm", "--yes"],
            &["cluster", "PvP", "open", "mods"],
            &["cluster", "PvP", "folder", "shared", "--group", "g"],
            &["cluster", "PvP", "config", "show"],
            &["cluster", "PvP", "launch", "--detach"],
            &["cluster", "PvP", "stop"],
            &["cluster", "PvP", "stats"],
            &["cluster", "PvP", "package", "add", "sodium", "cf:jei"],
            &["cluster", "PvP", "package", "ls"],
            &["cluster", "PvP", "modpack", "list"],
            &["cluster", "PvP", "bundle", "outdated"],
            &["cluster", "PvP", "world", "datapack", "add", "w", "a.zip"],
            &["cluster", "PvP", "screenshot", "ls"],
            &["cluster", "PvP", "log", "show"],
            &["cluster", "PvP", "share", "collaborator", "add", "Steve"],
            &["cluster", "PvP", "share", "cloud", "sync"],
            &["cluster", "PvP", "bisect", "start"],
        ] {
            let json = lowered_json(args);
            assert!(json.contains(r#""cluster":"PvP""#), "{args:?}: {json}");
            assert!(!json.contains(r#""cluster":"""#), "{args:?}: {json}");
            assert!(!json.contains(r#""cluster":null"#), "{args:?}: {json}");
        }
    }

    #[test]
    fn a_cluster_named_like_a_command_is_picked_by_its_id() {
        // clap reads a command word before a positional, so `cluster info info` cannot work
        assert!(Cli::try_parse_from(["oneclient", "cluster", "info", "info"]).is_err());
        assert!(lowered_json(&["cluster", "4", "info"]).contains(r#""cluster":"4""#));
    }

    #[test]
    fn collection_commands_take_no_cluster() {
        assert!(matches!(
            lower(&["clusters", "ls"]),
            Command::Cluster(ClusterCommand::List { .. })
        ));
        assert!(matches!(
            lower(&["clusters", "launch", "--last"]),
            Command::Launch(LaunchArgs {
                last: true,
                cluster: None,
                ..
            })
        ));
        assert!(matches!(
            lower(&["cloud", "sync"]),
            Command::Share(ShareCommand::Cloud(CloudCommand::Sync { cluster: None }))
        ));
        assert!(matches!(
            lower(&["package", "search", "sodium"]),
            Command::Package(PackageCommand::Browse(PackageBrowse::Search(_)))
        ));
    }

    #[test]
    fn browsing_is_not_offered_inside_a_cluster() {
        assert!(
            Cli::try_parse_from(["oneclient", "cluster", "PvP", "package", "search", "x"]).is_err()
        );
        assert!(Cli::try_parse_from(["oneclient", "cluster", "PvP", "create", "x"]).is_err());
    }
}
