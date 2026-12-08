use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use oneclient_auth::AuthService;
use oneclient_broker::{
    Activity, ActivityKind, BoxFuture, BrokerHost, ChangeKind, ChangeRule, ConfirmPrompt,
    GameAccount, ModSignIn, OpenTarget, PickMode, PickRequest, SignInAnswer, WantedDownload,
};
use oneclient_events::EventBus;
use oneclient_sandbox::connections::Connection;
use uuid::Uuid;

use super::SecurityService;

/// The launcher side of one game's broker
pub struct LauncherBrokerHost {
    pub(crate) cluster_id: i64,
    pub(crate) cluster_name: String,
    /// The instance's own folder; picked files are copied in here
    pub(crate) cluster_dir: PathBuf,
    /// The folders the game reads and writes: the instance and the game
    /// folder, when that's somewhere else
    pub(crate) game_roots: Vec<PathBuf>,
    pub(crate) sandboxed: bool,
    pub(crate) auth: Arc<AuthService>,
    pub(crate) events: EventBus,
    pub(crate) security: Arc<SecurityService>,
    /// The folder the user last agreed to import from, and when: dropping
    /// several files at once asks once
    recent_import: parking_lot::Mutex<Option<(PathBuf, Instant)>>,
    /// Watching the user's Downloads folder for a file a mod waits for
    downloads_watch: parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// When the game signed in to servers lately
    recent_joins: parking_lot::Mutex<std::collections::VecDeque<Instant>>,
    /// Answers about mods' sign-ins whose jar couldn't be told, for this
    /// launch only: by the class they named
    sign_ins_this_launch: parking_lot::Mutex<std::collections::HashMap<String, bool>>,
    /// For the game's process id, while it runs
    state: std::sync::Weak<crate::state::LauncherState>,
    /// Windows: the game's AppContainer, whose every process counts as the
    /// game's
    container_sid: parking_lot::Mutex<Option<String>>,
    /// The game's server connections, as last seen
    servers: parking_lot::Mutex<ServerWatch>,
    discord: oneclient_discord::DiscordRpc,
}

impl Drop for LauncherBrokerHost {
    fn drop(&mut self) {
        if let Some(watch) = self.downloads_watch.get_mut().take() {
            watch.abort();
        }
    }
}

/// How long the launcher waits for an answer before refusing
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);
/// Further drops from the same folder within this time of the question
/// don't ask again: dropping several files at once asks once
const IMPORT_GRACE: Duration = Duration::from_secs(15);
/// How long a mod may wait for the user to download a file
const DOWNLOAD_WATCH: Duration = Duration::from_secs(15 * 60);

impl LauncherBrokerHost {
    pub(crate) fn new(
        state: &Arc<crate::state::LauncherState>,
        cluster: &oneclient_cluster::Cluster,
        cluster_dir: PathBuf,
        game_roots: Vec<PathBuf>,
        sandboxed: bool,
    ) -> Self {
        Self {
            cluster_id: cluster.id,
            cluster_name: cluster.name.clone(),
            cluster_dir,
            game_roots,
            sandboxed,
            auth: Arc::clone(&state.auth),
            events: state.services.events.clone(),
            security: Arc::clone(&state.security),
            recent_import: parking_lot::Mutex::new(None),
            downloads_watch: parking_lot::Mutex::new(None),
            recent_joins: parking_lot::Mutex::default(),
            sign_ins_this_launch: parking_lot::Mutex::default(),
            state: Arc::downgrade(state),
            container_sid: parking_lot::Mutex::new(None),
            servers: parking_lot::Mutex::default(),
            discord: state.discord.clone(),
        }
    }

    /// The game's AppContainer, once the sandbox has made it
    pub(crate) fn set_container(&self, sid: Option<String>) {
        *self.container_sid.lock() = sid;
    }

    /// The game's connections now, if this system can tell
    async fn game_connections(&self) -> Option<Vec<Connection>> {
        let pid = self.state.upgrade()?.games.pid(self.cluster_id)?;
        let sid = self.container_sid.lock().clone();
        tokio::task::spawn_blocking(move || {
            oneclient_sandbox::connections::game_connections(pid, sid.as_deref())
        })
        .await
        .ok()
        .flatten()
    }

    /// Looks at the game's connections every few seconds while it runs, so
    /// a sign-in can tell the connection just opened for it from older ones
    pub(crate) fn watch_connections(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(WATCH_EVERY).await;
                let Some(host) = host.upgrade() else { return };
                if let Some(connections) = host.game_connections().await {
                    host.servers.lock().observe(&connections, Instant::now());
                }
            }
        });
    }

    /// Counts a server sign-in; true when it makes [`RECENT_JOINS`] within
    /// [`RECENT_JOIN_WINDOW`], once per window
    fn many_recent_joins(&self) -> bool {
        count_join(&mut self.recent_joins.lock(), Instant::now())
    }
}

/// How often the game's connections are looked at
const WATCH_EVERY: Duration = Duration::from_secs(2);
/// A server connection first seen this recently can be the one a sign-in is
/// for: the game signs in right after connecting
const FRESH: Duration = Duration::from_secs(10);

type ConnectionKey = (std::net::SocketAddr, std::net::SocketAddr);

fn connection_key(c: &Connection) -> ConnectionKey {
    (c.local, c.remote)
}

/// The game's connections to game servers: when each was first seen, and
/// which a sign-in went with
#[derive(Debug, Default)]
struct ServerWatch {
    first_seen: std::collections::HashMap<ConnectionKey, Instant>,
    signed: std::collections::HashSet<ConnectionKey>,
}

impl ServerWatch {
    /// Takes in a listing of the game's connections; its game-server ones
    fn observe(&mut self, connections: &[Connection], now: Instant) -> Vec<Connection> {
        let servers: Vec<Connection> = connections
            .iter()
            .filter(|c| c.to_game_server())
            .copied()
            .collect();
        let open: std::collections::HashSet<ConnectionKey> =
            servers.iter().map(connection_key).collect();
        // closed ones are forgotten
        self.first_seen.retain(|key, _| open.contains(key));
        self.signed.retain(|key| open.contains(key));
        for key in open {
            self.first_seen.entry(key).or_insert(now);
        }
        servers
    }

    /// At a sign-in: the server connections it can be for (just opened, no
    /// sign-in yet), and those an earlier sign-in went with that are still
    /// open
    fn at_sign_in(
        &mut self,
        connections: &[Connection],
        now: Instant,
    ) -> (Vec<Connection>, Vec<Connection>) {
        let servers = self.observe(connections, now);
        let fresh = servers
            .iter()
            .filter(|c| {
                let key = connection_key(c);
                !self.signed.contains(&key)
                    && self
                        .first_seen
                        .get(&key)
                        .is_some_and(|seen| now.duration_since(*seen) <= FRESH)
            })
            .copied()
            .collect();
        let still_on = servers
            .iter()
            .filter(|c| c.established && self.signed.contains(&connection_key(c)))
            .copied()
            .collect();
        (fresh, still_on)
    }

    fn sign(&mut self, connections: &[Connection]) {
        self.signed.extend(connections.iter().map(connection_key));
    }
}

fn addresses(connections: &[Connection]) -> String {
    connections
        .iter()
        .map(|c| c.remote.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Sign-ins within [`RECENT_JOIN_WINDOW`] that are worth telling the user
/// about. Joining a server signs in once, hopping between a few is normal,
/// and mods such as Essential and Poly+ sign in to their own services at
/// every launch: a modpack with ten of them stays below this
const RECENT_JOINS: usize = 12;
const RECENT_JOIN_WINDOW: Duration = Duration::from_secs(10 * 60);

fn count_join(joins: &mut std::collections::VecDeque<Instant>, now: Instant) -> bool {
    while joins
        .front()
        .is_some_and(|at| now.duration_since(*at) > RECENT_JOIN_WINDOW)
    {
        joins.pop_front();
    }
    joins.push_back(now);
    // exactly at the threshold: told once, not on every join after it
    joins.len() == RECENT_JOINS
}

/// Waits for `wanted` to show up in `downloads` and copies it into `folder`
/// below `root`. Only a file with exactly the size and hash the mod named is
/// copied, so the game learns nothing else about the folder
async fn watch_downloads(
    downloads: PathBuf,
    root: PathBuf,
    folder: PathBuf,
    wanted: WantedDownload,
) -> Option<(PathBuf, PathBuf)> {
    let until = Instant::now() + DOWNLOAD_WATCH;
    // files already hashed, by name and modification time
    let mut seen = std::collections::HashSet::new();
    while Instant::now() < until {
        if let Ok(mut entries) = tokio::fs::read_dir(&downloads).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                let extension = path
                    .extension()
                    .map(|e| e.to_string_lossy().to_ascii_lowercase());
                if extension.as_deref() != Some(wanted.extension.as_str()) {
                    continue;
                }
                let Ok(metadata) = entry.metadata().await else {
                    continue;
                };
                if !metadata.is_file() || metadata.len() != wanted.size {
                    continue;
                }
                if !seen.insert((path.clone(), metadata.modified().ok())) {
                    continue;
                }
                if polyio::sha1_file(&path).await.ok().as_deref() != Some(wanted.sha1.as_str()) {
                    continue;
                }
                let name = path.file_name()?.to_owned();
                // into the game's own folder, which it may have filled with
                // links; written whole under another name, then renamed,
                // so the mod watching the folder only ever sees all of it
                let (from, root, folder) = (path.clone(), root.clone(), folder.clone());
                let copy = tokio::task::spawn_blocking(move || {
                    polyio::confined::copy_into(&root, &folder, &name, &from)
                })
                .await
                .ok()?
                .inspect_err(|err| tracing::warn!("couldn't hand the download over: {err}"))
                .ok()?;
                return Some((path, copy));
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    None
}

impl BrokerHost for LauncherBrokerHost {
    fn real_token(&self, account: Uuid) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async move {
            // renews when expired, so a game never loses its session mid-play
            self.auth
                .account_for_launch(account)
                .await
                .map(|account| account.access_token)
                .map_err(|e| e.to_string())
        })
    }

    fn record(&self, activity: Activity) {
        match &activity.kind {
            ActivityKind::Alarm { reason, caller, .. } => {
                tracing::warn!(cluster_id = self.cluster_id, %reason, %caller, "rat alarm");
                self.events
                    .notify(format!("Blocked a mod in {}", self.cluster_name))
                    .body(format!(
                        "{}. OneClient stopped it and your account is safe. Mod: {}. If you didn't expect this, close the game and remove mods you don't trust.",
                        capitalise(reason),
                        caller_label(caller)
                    ))
                    .error()
                    .send();
            }
            ActivityKind::SensitiveAccess { path, caller } => {
                self.events
                    .notify(format!("Blocked a mod in {}", self.cluster_name))
                    .body(format!(
                        "A mod ({}) tried to read {path}. The sandbox kept it out.",
                        caller_label(caller)
                    ))
                    .error()
                    .send();
            }
            ActivityKind::Join { caller, .. } => {
                if caller != "minecraft" {
                    self.events
                        .notify("Signed in to a mod's server")
                        .body(format!(
                            "{} verified your Minecraft account with its server.",
                            caller_label(caller)
                        ))
                        .info()
                        .send();
                }
                // the caller is the game's word: a mod can call itself
                // "minecraft", so how often counts whoever asked
                if self.many_recent_joins() {
                    self.events
                        .notify(format!("Many server sign-ins in {}", self.cluster_name))
                        .body(format!(
                            "The game signed in to servers {RECENT_JOINS} times in {} minutes. If you weren't joining servers, a mod may be using your account to sign in elsewhere: close the game and remove mods you don't trust.",
                            RECENT_JOIN_WINDOW.as_secs() / 60
                        ))
                        .error()
                        .send();
                }
            }
            ActivityKind::Refused { what, caller, .. } => {
                self.events
                    .notify(format!("Blocked a mod in {}", self.cluster_name))
                    .body(format!(
                        "{} tried to {what}. Your Security settings don't allow that, so OneClient refused.",
                        capitalise(&caller_label(caller))
                    ))
                    .error()
                    .send();
            }
            // allowed without asking: the user still hears of it
            ActivityKind::Allowed {
                what,
                caller,
                asked: false,
                ..
            } => {
                self.events
                    .notify(format!("A mod changed your account in {}", self.cluster_name))
                    .body(format!(
                        "{} got to {what}, as your Security settings allow. If you didn't do this, undo it and change the setting to Ask.",
                        capitalise(&caller_label(caller))
                    ))
                    .info()
                    .send();
            }
            ActivityKind::BadHandshake => {
                tracing::warn!(
                    cluster_id = self.cluster_id,
                    "rejected a broker connection without the launch key"
                );
            }
            _ => {}
        }
        self.security.push(activity);
    }

    fn open(&self, target: OpenTarget) {
        let Some(ui) = self.security.ui() else {
            return;
        };
        match target {
            OpenTarget::Url(url) => ui.open_url(url.as_str()),
            OpenTarget::Path(path) => ui.open_path(&path),
        }
    }

    fn pick(&self, request: PickRequest) -> BoxFuture<'_, Option<PathBuf>> {
        Box::pin(async move {
            let ui = self.security.ui()?;
            let mode = request.mode;
            let chosen = ui.pick(request).await?;
            // a shared folder shares everything below it
            let refusal = match mode {
                PickMode::OpenFolder => oneclient_sandbox::grant_refusal(&chosen),
                _ => oneclient_sandbox::sensitive_reason(&chosen),
            };
            if let Some(reason) = refusal {
                self.events
                    .notify("Can't share that with the game")
                    .body(format!(
                        "That location holds {reason}, so OneClient won't give a game access to it."
                    ))
                    .error()
                    .send();
                return None;
            }
            if !self.sandboxed {
                return Some(chosen);
            }
            match mode {
                PickMode::OpenFile => self.copy_in(&chosen).await,
                PickMode::SaveFile => Some(self.export(chosen).await),
                PickMode::OpenFolder => self.share_folder(chosen).await,
            }
        })
    }

    fn confirm(&self, mut prompt: ConfirmPrompt) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            prompt.body = format!("{}\n\nInstance: {}", prompt.body, self.cluster_name);
            let Some(ui) = self.security.ui() else {
                return false;
            };
            tokio::time::timeout(CONFIRM_TIMEOUT, ui.confirm(prompt))
                .await
                .unwrap_or(false)
        })
    }

    fn sign_in_server(&self) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async move {
            let Some(connections) = self.game_connections().await else {
                return Ok(String::new());
            };
            let (fresh, still_on) = self.servers.lock().at_sign_in(&connections, Instant::now());
            // a mod's own service, or a server the game already signed in to
            if fresh.is_empty() {
                return Ok(String::new());
            }
            let to = addresses(&fresh);
            if !still_on.is_empty() {
                let on = addresses(&still_on);
                let allowed = self
                    .confirm(ConfirmPrompt {
                        title: "Sign in to a second server?".into(),
                        body: format!(
                            "The game is signing in to {to} while it's still on {on}. A mod can do this behind your back to use your account on another server, for example to give your items away.\n\nOnly allow it if you just joined another server yourself. Otherwise close the game and remove mods you don't trust."
                        ),
                        allow: "Allow".into(),
                    })
                    .await;
                if !allowed {
                    return Err(format!(
                        "the game tried to sign in to {to} while still on {on}, and you didn't allow it"
                    ));
                }
            }
            self.servers.lock().sign(&fresh);
            Ok(to)
        })
    }

    fn mod_sign_in(&self, request: ModSignIn) -> BoxFuture<'_, SignInAnswer> {
        Box::pin(async move {
            // read each time: a change in the launcher applies to the running game
            let settings = super::InstanceSecurity::load(self.cluster_id).await;
            match settings.mod_sign_ins {
                ChangeRule::Allow => return SignInAnswer::Allowed { asked: false },
                ChangeRule::Deny => {
                    return SignInAnswer::Refused(
                        "your Security settings don't let mods sign in with your account".into(),
                    );
                }
                ChangeRule::Ask => {}
            }

            let mut roots = self.game_roots.clone();
            if let Ok(metadata) = oneclient_common::paths::metadata_dir() {
                roots.push(metadata);
            }
            let jar = jar_identity(&request.source, roots).await;
            let remembered = match &jar {
                Some((hash, _)) => settings.sign_in_answer(hash),
                None => self
                    .sign_ins_this_launch
                    .lock()
                    .get(&request.caller)
                    .copied(),
            };
            if let Some(allowed) = remembered {
                return answer(allowed, false);
            }

            let shown = match &jar {
                Some((_, name)) => name.clone(),
                None => "A mod".to_string(),
            };
            let caller = if request.caller.is_empty() {
                String::new()
            } else {
                format!(" ({})", request.caller)
            };
            let allowed = self
                .confirm(ConfirmPrompt {
                    title: format!("Let {shown} sign in with your account?"),
                    body: format!(
                        "{shown}{caller} wants to prove to its own service that it's you. Mods like Essential do this for friends and cosmetics.\n\nA mod you allow can also use this to sign you in to servers while the game is open, so only allow mods you trust.{}",
                        if jar.is_some() {
                            " Your answer is kept for this mod."
                        } else {
                            " OneClient couldn't tell which file this mod is, so it will ask again next launch."
                        }
                    ),
                    allow: "Allow".into(),
                })
                .await;
            match jar {
                Some((hash, name)) => {
                    let mut settings = super::InstanceSecurity::load(self.cluster_id).await;
                    settings.remember_sign_in(hash, name, allowed);
                    if let Err(err) = settings.save(self.cluster_id).await {
                        tracing::warn!("could not save the sign-in answer: {err}");
                    }
                    self.security.settings_changed();
                }
                None => {
                    self.sign_ins_this_launch
                        .lock()
                        .insert(request.caller, allowed);
                }
            }
            answer(allowed, true)
        })
    }

    fn change_rule(&self, kind: ChangeKind) -> BoxFuture<'_, ChangeRule> {
        // read each time: a change in the launcher applies to the running game
        Box::pin(async move {
            super::InstanceSecurity::load(self.cluster_id)
                .await
                .change_rule(kind)
        })
    }

    fn accounts(&self) -> BoxFuture<'_, Vec<GameAccount>> {
        Box::pin(async move {
            self.auth
                .list_accounts()
                .await
                .into_iter()
                // the broker only has tokens for Microsoft accounts
                .filter(|a| a.kind == oneclient_auth::AccountKind::Microsoft && !a.signed_out)
                .map(|a| GameAccount {
                    id: a.id.to_string(),
                    name: a.username,
                })
                .collect()
        })
    }

    fn switch_account(&self, to: Uuid) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let account = self
                .auth
                .get_account(to)
                .await
                .filter(|a| a.kind == oneclient_auth::AccountKind::Microsoft && !a.signed_out)
                .ok_or("that isn't one of your OneClient accounts")?;
            // a launcher restart picks the broker back up as this account
            if let Some(mut saved) = super::SavedSession::load(self.cluster_id).await
                && let Some(descriptor) = &mut saved.broker
            {
                descriptor.account = to;
                let _ = saved.save(self.cluster_id).await;
            }
            self.events
                .notify(format!("Switched account in {}", self.cluster_name))
                .body(format!("The game now plays as {}.", account.username))
                .info()
                .send();
            Ok(())
        })
    }

    fn add_account(&self) {
        if let Some(ui) = self.security.ui() {
            ui.focus();
        }
        self.events
            .notify("Add the account in OneClient")
            .body("Open Settings, then Accounts, and sign in there. The game lists the new account right after.")
            .info()
            .send();
    }

    fn watch_downloads(&self, wanted: Option<WantedDownload>) {
        let mut slot = self.downloads_watch.lock();
        if let Some(previous) = slot.take() {
            previous.abort();
        }
        let Some(wanted) = wanted else {
            return;
        };
        if !self.sandboxed {
            return;
        }
        let Some(downloads) = directories::UserDirs::new()
            .and_then(|dirs| dirs.download_dir().map(Path::to_path_buf))
        else {
            return;
        };
        // where the mod looks: Downloads in the game's own home folder
        let root = self.cluster_dir.clone();
        let folder = Path::new(".oneclient").join("home").join("Downloads");
        let cluster_id = self.cluster_id;
        let cluster_name = self.cluster_name.clone();
        let events = self.events.clone();
        let security = Arc::clone(&self.security);
        *slot = Some(tokio::spawn(async move {
            let caller = wanted.caller.clone();
            let Some((from, copy)) = watch_downloads(downloads, root, folder, wanted).await else {
                return;
            };
            let name = copy
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            events
                .notify(format!("Gave {cluster_name} your download"))
                .body(format!("{name} is in the game now."))
                .info()
                .send();
            security.push(Activity::now(
                cluster_id,
                ActivityKind::Imported {
                    from: from.display().to_string(),
                    to: Some(copy.display().to_string()),
                    caller,
                },
            ));
        }));
    }

    fn game_presence(&self, shown: bool) {
        let any = self.security.game_presence(self.cluster_id, shown);
        self.discord.set_hidden(any);
    }

    fn reveal(&self, file: PathBuf) {
        if let Some(ui) = self.security.ui() {
            ui.reveal(&file);
        }
    }

    fn trash(&self, path: PathBuf) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            // the recycle bin doesn't take `\\?\` paths
            let path = dunce::simplified(&path).to_path_buf();
            let shown = path.display().to_string();
            match tokio::task::spawn_blocking(move || trash::delete(&path)).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(err)) => {
                    tracing::warn!(
                        cluster_id = self.cluster_id,
                        "couldn't trash {shown}: {err}"
                    );
                    Err(format!("couldn't move it to the trash: {err}"))
                }
                Err(err) => Err(err.to_string()),
            }
        })
    }

    fn import(&self, from: PathBuf, _caller: String) -> BoxFuture<'_, Option<PathBuf>> {
        Box::pin(async move {
            if !self.sandboxed || !from.is_absolute() {
                return None;
            }
            // judged by where it really is: the game can leave a link to
            // anywhere in its own folders, under an innocent name
            let real = tokio::fs::canonicalize(&from).await.ok()?;
            if let Some(reason) = oneclient_sandbox::sensitive_reason(&real) {
                self.events
                    .notify(format!("Blocked a mod in {}", self.cluster_name))
                    .body(format!(
                        "The game asked to copy in a file that holds {reason}. OneClient refused."
                    ))
                    .error()
                    .send();
                return None;
            }
            // only files: a folder could be the whole user profile
            if !tokio::fs::metadata(&real).await.ok()?.is_file() {
                return None;
            }
            // already the game's to read: nothing to copy or ask about
            if self.game_can_read(&real).await {
                return Some(from);
            }
            let folder = real.parent()?.to_path_buf();
            let name = real.file_name()?.to_string_lossy().to_string();
            let recent = matches!(
                &*self.recent_import.lock(),
                Some((dir, at)) if *dir == folder && at.elapsed() < IMPORT_GRACE
            );
            if !recent {
                let allowed = self
                    .confirm(ConfirmPrompt {
                        title: format!("Copy {name} into {}?", self.cluster_name),
                        body: format!(
                            "The game says you dropped this file onto its window:\n\n{}\n\nOneClient will copy it into the instance so the game can open it. If you didn't just drag a file into the game, choose Don't allow: a mod may be trying to read your files.",
                            real.display()
                        ),
                        allow: "Copy it in".into(),
                    })
                    .await;
                if !allowed {
                    return None;
                }
                // from the question, not from each file after it: a mod
                // can't keep the window open by importing more
                *self.recent_import.lock() = Some((folder, Instant::now()));
            }
            self.copy_in(&real).await
        })
    }
}

fn capitalise(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn answer(allowed: bool, asked: bool) -> SignInAnswer {
    if allowed {
        SignInAnswer::Allowed { asked }
    } else {
        SignInAnswer::Refused(if asked {
            "you didn't let it sign in".into()
        } else {
            "you didn't let this mod sign in before".into()
        })
    }
}

/// Jars bigger than this aren't hashed to tell a mod apart
const MAX_JAR: u64 = 512 * 1024 * 1024;

/// Whether the launcher may look at `path`, a jar the game named: a plain
/// local path inside `roots`, the folders the game runs from. The game can
/// name anything, and on Windows merely opening `\\host\share\x.jar` signs
/// in to that host with the user's Windows credentials
fn jar_path_allowed(path: &Path, roots: &[PathBuf]) -> bool {
    use std::path::Component;
    let plain = path.is_absolute()
        && path.components().all(|c| match c {
            Component::Prefix(prefix) => matches!(
                prefix.kind(),
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
            ),
            Component::ParentDir => false,
            _ => true,
        });
    plain && roots.iter().any(|root| path.starts_with(root))
}

/// The hash and file name of the jar a mod's call came from, as the agent
/// reported it. None when there's no such regular file among the folders
/// the game runs from
async fn jar_identity(source: &str, roots: Vec<PathBuf>) -> Option<(String, String)> {
    let path = PathBuf::from(source);
    // the launcher's own folders, in the long form Java reports paths in;
    // the reported path itself is never resolved, it may lead anywhere
    let roots: Vec<PathBuf> = roots
        .into_iter()
        .map(|root| dunce::canonicalize(&root).unwrap_or(root))
        .collect();
    if source.is_empty() || !jar_path_allowed(&path, &roots) {
        return None;
    }
    tokio::task::spawn_blocking(move || {
        use sha2::Digest;
        use std::io::Read;
        // opened without following a link anywhere below the root: the game
        // can plant links in its own folders
        let root = roots.iter().find(|root| path.starts_with(root))?;
        let mut file = polyio::confined::open_inside(root, path.strip_prefix(root).ok()?).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_JAR {
            return None;
        }
        let mut hasher = sha2::Sha256::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let read = file.read(&mut buffer).ok()?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        let hash = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let name = path.file_name()?.to_string_lossy().into_owned();
        Some((hash, name))
    })
    .await
    .ok()
    .flatten()
}

fn caller_label(caller: &str) -> String {
    if caller.is_empty() || caller == "minecraft" {
        "an unknown mod".into()
    } else {
        // a class name; the package usually names the mod
        caller.to_string()
    }
}

fn unique_in(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = Path::new(name)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap()
}

impl LauncherBrokerHost {
    /// The sandbox can't see the user's files, so a picked file is copied
    /// into the instance and the game gets the copy
    async fn copy_in(&self, chosen: &Path) -> Option<PathBuf> {
        let folder = Path::new(".oneclient").join("imports");
        let name = unique_in(&self.cluster_dir.join(&folder), chosen.file_name()?)
            .file_name()?
            .to_owned();
        let (root, from) = (self.cluster_dir.clone(), chosen.to_path_buf());
        // the game may have replaced the folder with a link to anywhere
        tokio::task::spawn_blocking(move || {
            polyio::confined::copy_into(&root, &folder, &name, &from)
        })
        .await
        .ok()?
        .inspect_err(|err| tracing::warn!("couldn't copy the file in: {err}"))
        .ok()
    }

    /// Whether `real`, a resolved path, is in a folder the game reads anyway
    async fn game_can_read(&self, real: &Path) -> bool {
        let grants = super::InstanceSecurity::load(self.cluster_id).await.grants;
        self.game_roots
            .iter()
            .chain(grants.iter().map(|grant| &grant.path))
            .filter_map(|root| std::fs::canonicalize(root).ok())
            .any(|root| real.starts_with(root))
    }

    /// The game writes inside the instance; once the file settles it is
    /// moved to where the user asked
    async fn export(&self, destination: PathBuf) -> PathBuf {
        let folder = Path::new(".oneclient").join("exports");
        let dir = self.cluster_dir.join(&folder);
        let _ = polyio::create_dir_all(&dir).await;
        let staging = unique_in(&dir, destination.file_name().unwrap_or_default());
        let events = self.events.clone();
        let watch = staging.clone();
        let root = self.cluster_dir.clone();
        let relative = folder.join(staging.file_name().unwrap_or_default());
        tokio::spawn(async move {
            let mut last = None;
            for _ in 0..(30 * 60) {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let size = std::fs::metadata(&watch).ok().map(|m| m.len());
                if size.is_some() && size == last {
                    // what the game wrote, never a file of the user's that
                    // it left a link to in its place
                    let (root, relative, to) =
                        (root.clone(), relative.clone(), destination.clone());
                    let copied = tokio::task::spawn_blocking(move || {
                        let mut from = polyio::confined::open_inside(&root, &relative)?;
                        let mut file = std::fs::File::create(&to)?;
                        std::io::copy(&mut from, &mut file).map(drop)
                    })
                    .await
                    .is_ok_and(|copied| copied.is_ok());
                    if copied {
                        let _ = polyio::remove_file(&watch).await;
                        events
                            .notify("Saved from the game")
                            .body(destination.display().to_string())
                            .info()
                            .send();
                    }
                    return;
                }
                last = size;
            }
        });
        staging
    }

    async fn share_folder(&self, chosen: PathBuf) -> Option<PathBuf> {
        let mut settings = super::InstanceSecurity::load(self.cluster_id).await;
        // never shared live if it couldn't be shared at all
        settings.grant(chosen.clone(), false).ok()?;
        let _ = settings.save(self.cluster_id).await;
        match oneclient_sandbox::grant_live(self.cluster_id, &chosen, false) {
            Ok(true) => Some(chosen),
            _ => {
                self.events
                    .notify("Folder shared from the next launch")
                    .body(format!(
                        "{} will be available to this instance after you restart the game.",
                        chosen.display()
                    ))
                    .info()
                    .send();
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_jars_in_the_game_s_folders_are_looked_at() {
        let root = std::env::temp_dir().join("oneclient-jar-roots");
        let roots = vec![root.clone()];
        assert!(jar_path_allowed(&root.join("mods").join("a.jar"), &roots));
        assert!(!jar_path_allowed(&root.join("..").join("a.jar"), &roots));
        assert!(!jar_path_allowed(Path::new("mods/a.jar"), &roots));
        assert!(!jar_path_allowed(
            &std::env::temp_dir().join("a.jar"),
            &roots
        ));
        #[cfg(windows)]
        {
            // opening these would sign in to the host with Windows credentials
            let unc = vec![PathBuf::from(r"\\evil.example\share")];
            assert!(!jar_path_allowed(
                Path::new(r"\\evil.example\share\a.jar"),
                &unc
            ));
            let verbatim = vec![PathBuf::from(r"\\?\UNC\evil.example\share")];
            assert!(!jar_path_allowed(
                Path::new(r"\\?\UNC\evil.example\share\a.jar"),
                &verbatim
            ));
        }
    }

    #[tokio::test]
    async fn a_mod_is_told_apart_by_its_jar() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dunce::canonicalize(dir.dir_path()).unwrap();
        std::fs::create_dir_all(root.join("mods")).unwrap();
        let jar = root.join("mods").join("essential.jar");
        std::fs::write(&jar, b"jar").unwrap();

        let (hash, name) = jar_identity(&jar.display().to_string(), vec![root.clone()])
            .await
            .unwrap();
        assert_eq!(name, "essential.jar");
        let expected: String = <sha2::Sha256 as sha2::Digest>::digest(b"jar")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(hash, expected);
        assert_eq!(jar_identity("", vec![root.clone()]).await, None);
        // outside the game's folders: not even opened
        assert_eq!(
            jar_identity(&jar.display().to_string(), vec![root.join("other")]).await,
            None
        );
        #[cfg(unix)]
        {
            // a link the game planted isn't followed
            let link = root.join("mods").join("link.jar");
            std::os::unix::fs::symlink(&jar, &link).unwrap();
            assert_eq!(
                jar_identity(&link.display().to_string(), vec![root.clone()]).await,
                None
            );
        }
    }

    fn connection(local_port: u16, remote: &str) -> Connection {
        Connection {
            local: std::net::SocketAddr::from(([10, 0, 0, 2], local_port)),
            remote: remote.parse().unwrap(),
            established: true,
        }
    }

    #[test]
    fn a_sign_in_goes_with_the_server_connection_just_opened() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut watch = ServerWatch::default();
        // a mod's long-lived connection on some other port, and its web service
        let other = connection(50001, "203.0.113.9:8080");
        let web = connection(50002, "104.20.34.54:443");
        watch.observe(&[other, web], at(0));

        // joining Hypixel: its connection is the fresh one
        let hypixel = connection(50003, "172.65.0.1:25565");
        let (fresh, on) = watch.at_sign_in(&[other, web, hypixel], at(60));
        assert_eq!(fresh, [hypixel]);
        assert!(on.is_empty());
        watch.sign(&fresh);

        // Essential signing in to its service while the player is on Hypixel
        let (fresh, on) = watch.at_sign_in(&[other, web, hypixel], at(90));
        assert!(fresh.is_empty(), "nothing new to sign in to: {fresh:?}");
        assert_eq!(on, [hypixel]);

        // a hidden second server while still on Hypixel
        let hidden = connection(50004, "172.65.0.2:25565");
        let (fresh, on) = watch.at_sign_in(&[other, web, hypixel, hidden], at(120));
        assert_eq!(fresh, [hidden]);
        assert_eq!(on, [hypixel], "this is when the user is asked");
    }

    #[test]
    fn leaving_a_server_before_joining_the_next_asks_nothing() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut watch = ServerWatch::default();
        let first = connection(50001, "172.65.0.1:25565");
        let (fresh, _) = watch.at_sign_in(&[first], at(0));
        watch.sign(&fresh);
        // the first connection closed before the second opened
        let second = connection(50002, "198.51.100.7:25565");
        let (fresh, on) = watch.at_sign_in(&[second], at(30));
        assert_eq!(fresh, [second]);
        assert!(on.is_empty());
    }

    #[test]
    fn frequent_sign_ins_are_told_once_per_window() {
        let start = Instant::now();
        let mut joins = std::collections::VecDeque::new();
        let at = |secs| start + Duration::from_secs(secs);
        // ten mods signing in at launch say nothing; the twelfth sign-in in
        // ten minutes does, once
        let told: Vec<bool> = (0..14)
            .map(|i| count_join(&mut joins, at(i * 30)))
            .collect();
        let mut expected = [false; 14];
        expected[RECENT_JOINS - 1] = true;
        assert_eq!(told, expected);
        // long after, a few joins are quiet again
        assert!(!count_join(&mut joins, at(3600)));
    }

    #[tokio::test]
    async fn only_the_exact_download_is_handed_over() {
        let root = std::env::temp_dir().join(format!("oneclient-downloads-{}", Uuid::new_v4()));
        let downloads = root.join("Downloads");
        let into = root.join("instance");
        std::fs::create_dir_all(&downloads).unwrap();
        // same size and extension, other content; still downloading; the one
        std::fs::write(downloads.join("decoy.zip"), b"other").unwrap();
        std::fs::write(downloads.join("pack.zip.crdownload"), b"right").unwrap();
        std::fs::write(downloads.join("Pack.ZIP"), b"right").unwrap();
        let sha1 = polyio::sha1_file(downloads.join("Pack.ZIP")).await.unwrap();

        let wanted = WantedDownload::new("zip", 5, &sha1, "resourcify".into()).unwrap();
        let (from, copy) = watch_downloads(
            downloads.clone(),
            root.clone(),
            PathBuf::from("instance"),
            wanted,
        )
        .await
        .unwrap();
        assert_eq!(from, downloads.join("Pack.ZIP"));
        assert_eq!(copy, into.join("Pack.ZIP"));
        assert_eq!(std::fs::read(&copy).unwrap(), b"right");
        // nothing else, and no leftovers
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 1);

        let _ = std::fs::remove_dir_all(root);
    }
}
