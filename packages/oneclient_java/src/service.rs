use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use oneclient_events::{Choice, EventBus, GroupedProgressSession, Prompt, Signal};
use oneclient_net::RequestClient;

use crate::checker::{self, JavaCheckInfo};
use crate::data::{JavaPackage, JavaRuntime};
use crate::error::{JavaError, JavaResult};
use crate::platform::{self, HostArch, HostTarget};
use crate::resolve::resolve_java_executable;
use crate::store::JavaStore;
use crate::vendors::{self, JavaVendor};

/// Choice ids for the "Java required" prompt front-ends match on these
pub const JAVA_CHOICE_DOWNLOAD: &str = "java.download";
pub const JAVA_CHOICE_FOLDER: &str = "java.folder";

/// Tells the front-end to show its vendor list rather than another picker
pub const JAVA_VENDOR_HINT: &str = "java-vendor";

pub const LEGACY_MACOS_CHOICE_DOWNGRADE: &str = "java.legacy_macos.downgrade";
pub const LEGACY_MACOS_CHOICE_KEEP: &str = "java.legacy_macos.keep";
/// Newest Java whose AWT still loads on macOS 10.x
pub const LEGACY_MACOS_MAX_MAJOR: u32 = 21;

pub const INSTALLABLE_MAJORS: &[u32] = &[8, 11, 16, 17, 18, 19, 20, 21, 22, 23];

pub const PROBE_VERSION: u32 = 2;

const PATCH_FLOORS: &[(u32, &[u32])] = &[(25, &[25, 0, 5])];

const _: () = assert!(PROBE_VERSION > 0);

enum JavaPromptAnswer {
    Download,
    PickFolder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableJava {
    pub major: u32,
    pub package: JavaPackage,
}

pub struct JavaService {
    store: Arc<dyn JavaStore>,
    net: RequestClient,
    events: EventBus,
    host: String,
    no_fixed_package: Mutex<BTreeSet<(String, u32, String)>>,
}

impl JavaService {
    #[must_use]
    pub fn new(store: Arc<dyn JavaStore>, net: RequestClient, events: EventBus) -> Self {
        Self {
            store,
            net,
            events,
            host: String::new(),
            no_fixed_package: Mutex::default(),
        }
    }

    #[must_use]
    pub fn with_host(mut self, host: impl Into<String>) -> Self {
        self.host = host.into();
        self
    }

    #[must_use]
    pub fn net(&self) -> &RequestClient {
        &self.net
    }

    #[must_use]
    pub fn events(&self) -> &EventBus {
        &self.events
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn list_runtimes(&self) -> JavaResult<Vec<JavaRuntime>> {
        let mut runtimes = Vec::new();
        for mut runtime in self.store.list().await? {
            if !self.recorded_here(&runtime) {
                if usable_here(&runtime) {
                    runtimes.push(runtime);
                }
                continue;
            }
            if runtime.host.is_empty() && !self.host.is_empty() && usable_here(&runtime) {
                runtime.host.clone_from(&self.host);
                runtime = self.store.upsert(&runtime).await?;
            }
            if runtime.probe_version == PROBE_VERSION && Path::new(&runtime.absolute_path).is_file()
            {
                runtimes.push(runtime);
            } else if let Some(runtime) = self.revalidate(runtime).await? {
                runtimes.push(runtime);
            }
        }
        Ok(runtimes)
    }

    /// Checks if file wasn't deleted manually
    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn has_vendor_runtime(
        &self,
        vendor: &JavaVendor,
        major: Option<u32>,
    ) -> JavaResult<bool> {
        Ok(self.list_runtimes().await?.iter().any(|runtime| {
            &runtime.vendor == vendor
                && major.is_none_or(|major| runtime.major == major)
                && Path::new(&runtime.absolute_path).is_file()
        }))
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn runtime_for_profile(
        &self,
        java_path: Option<&str>,
    ) -> JavaResult<Option<JavaRuntime>> {
        let Some(path) = java_path else {
            return Ok(None);
        };
        let Some(runtime) = self.store.get_by_path(path).await? else {
            return Ok(None);
        };
        self.revalidate(runtime).await
    }

    pub async fn pinned_major(&self, java_path: Option<&str>) -> JavaResult<Option<u32>> {
        let Some(path) = java_path else {
            return Ok(None);
        };
        Ok(self
            .store
            .get_by_path(path)
            .await?
            .map(|runtime| runtime.major))
    }

    #[tracing::instrument(level = "debug", skip(self))]
    async fn revalidate(&self, runtime: JavaRuntime) -> JavaResult<Option<JavaRuntime>> {
        if !self.recorded_here(&runtime) {
            if usable_here(&runtime) {
                return Ok(Some(runtime));
            }
            tracing::debug!(
                path = %runtime.absolute_path,
                host = %runtime.host,
                "skipping a Java runtime another install recorded in this data folder"
            );
            return Ok(None);
        }

        #[cfg(unix)]
        crate::install::restore_executable_bits(Path::new(&runtime.absolute_path));

        if !Path::new(&runtime.absolute_path).is_file() {
            tracing::warn!(
                path = %runtime.absolute_path,
                "forgetting recorded Java runtime: the executable is gone"
            );
            self.store.delete_by_path(&runtime.absolute_path).await?;
            self.events.signal(Signal::JavaChanged);
            return Ok(None);
        }

        if runtime.probe_version == PROBE_VERSION {
            return Ok(Some(runtime));
        }

        match checker::check_java_runtime(runtime.absolute_path.clone()).await {
            Ok(info) => Ok(Some(
                self.persist(Path::new(&runtime.absolute_path), &info)
                    .await?,
            )),
            Err(err) if err.is_invalid_installation() => {
                tracing::warn!(
                    path = %runtime.absolute_path,
                    "forgetting recorded Java runtime: {err}"
                );
                self.store.delete_by_path(&runtime.absolute_path).await?;
                Ok(None)
            }
            Err(err) => {
                tracing::warn!(
                    path = %runtime.absolute_path,
                    "could not re-probe recorded Java runtime, trusting the record: {err}"
                );
                Ok(Some(runtime))
            }
        }
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn available_versions(&self, vendor: &JavaVendor) -> JavaResult<Vec<AvailableJava>> {
        let Some(provider) = provider_for_vendor(vendor) else {
            return Ok(Vec::new());
        };

        let packages = provider.list_packages(None, &self.net).await?;

        let mut by_major = BTreeMap::<u32, JavaPackage>::new();
        for package in packages {
            let Some(&major) = package.java_version.first() else {
                continue;
            };
            by_major.entry(major).or_insert(package);
        }

        let mut available: Vec<AvailableJava> = by_major
            .into_iter()
            .map(|(major, package)| AvailableJava { major, package })
            .collect();

        available.sort_by_key(|entry| std::cmp::Reverse(entry.major));
        Ok(available)
    }

    /// `None` when the vendor publishes nothing for this major on this host
    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn latest_package(
        &self,
        vendor: &JavaVendor,
        major: u32,
    ) -> JavaResult<Option<JavaPackage>> {
        let Some(provider) = provider_for_vendor(vendor) else {
            return Ok(None);
        };

        provider
            .latest_package_by_major(major, &HostTarget::runtime_arches(), &self.net)
            .await
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn rescan(&self) -> JavaResult<()> {
        self.register_located(&crate::locate::locate_java().await?)
            .await
    }

    #[tracing::instrument(skip(self))]
    pub async fn add_custom_runtime(&self, folder: PathBuf) -> JavaResult<JavaRuntime> {
        let executable = resolve_java_executable(&folder)?;
        self.register_checked(&executable, None).await
    }

    #[tracing::instrument(skip(self))]
    pub async fn remove_runtime(&self, absolute_path: &str) -> JavaResult<()> {
        self.store.delete_by_path(absolute_path).await?;

        crate::platform::forget_dedicated_gpu(Path::new(absolute_path)).await;

        let removed_files =
            match crate::install::remove_installed_package(Path::new(absolute_path)).await {
                Ok(removed) => removed,
                Err(err) => {
                    tracing::warn!("could not remove the installed Java files: {err:#}");
                    false
                }
            };

        tracing::info!(removed_files, "removed Java runtime");
        Ok(())
    }

    /// A recorded JRE is kept only as a fallback so a system scan gets its
    /// chance to turn up a JDK of the same major first
    #[tracing::instrument(level = "debug", skip(self, progress))]
    pub async fn prepare(
        &self,
        major: u32,
        native_ok: bool,
        search_system: bool,
        auto_install: bool,
        progress: Option<&GroupedProgressSession>,
    ) -> JavaResult<JavaRuntime> {
        let recorded = self.best_recorded_for_major(major, native_ok).await?;

        if let Some(runtime) = &recorded
            && runtime.is_jdk
            && !below_patch_floor(&runtime.version)
        {
            return Ok(self
                .prefer_native(runtime.clone(), native_ok, search_system, progress)
                .await);
        }

        let mut chosen = recorded;
        if search_system
            && let Some(better) = self
                .locate_better(major, native_ok, chosen.as_ref())
                .await?
        {
            chosen = Some(better);
        }

        if let Some(runtime) = chosen {
            if below_patch_floor(&runtime.version) {
                match self.download_and_register(major, native_ok, progress).await {
                    Ok(fixed) if !below_patch_floor(&fixed.version) => return Ok(fixed),
                    Ok(fixed) => tracing::warn!(
                        version = %runtime.version,
                        downloaded = %fixed.version,
                        "keeping a Java build with known GC bugs, the download has them too"
                    ),
                    Err(err) => tracing::warn!(
                        version = %runtime.version,
                        "keeping a Java build with known GC bugs, no newer one installed: {err}"
                    ),
                }
            }
            return Ok(self
                .prefer_native(runtime, native_ok, false, progress)
                .await);
        }

        if auto_install {
            return self.download_and_register(major, native_ok, progress).await;
        }

        self.prompt_and_install(major, native_ok, progress).await
    }

    #[tracing::instrument(level = "debug", skip(self, runtime, progress), fields(path = %runtime.absolute_path))]
    pub async fn replace_below_floor(
        &self,
        runtime: JavaRuntime,
        progress: Option<&GroupedProgressSession>,
    ) -> JavaRuntime {
        if !below_patch_floor(&runtime.version) {
            return runtime;
        }

        let mut candidates: Vec<JavaRuntime> = match self.list_runtimes().await {
            Ok(runtimes) => runtimes
                .into_iter()
                .filter(|candidate| fixed_replacement_for(&runtime, candidate))
                .collect(),
            Err(err) => {
                tracing::warn!("could not list Java runtimes: {err}");
                Vec::new()
            }
        };
        candidates.sort_by_key(|a| std::cmp::Reverse(pick_order(a, &runtime.vendor)));

        let mut fixed = None;
        for candidate in candidates {
            if let Ok(Some(valid)) = self.revalidate(candidate).await {
                fixed = Some(valid);
                break;
            }
        }

        let key = (
            runtime.vendor.to_string(),
            runtime.major,
            runtime.os_arch.clone(),
        );
        let asked = self
            .no_fixed_package
            .lock()
            .is_ok_and(|known| known.contains(&key));
        if fixed.is_none() && !asked {
            let arches = HostArch::from_os_arch(&runtime.os_arch).map_or_else(
                || runtime_arches(platform::runs_natively(&runtime.os_arch)),
                |arch| vec![arch],
            );
            match self
                .install_vendor_runtime(&runtime.vendor, runtime.major, &arches, true, progress)
                .await
            {
                Ok(downloaded) if fixed_replacement_for(&runtime, &downloaded) => {
                    fixed = Some(downloaded);
                }
                Ok(downloaded) => tracing::warn!(
                    downloaded = %downloaded.version,
                    "downloaded Java build does not match the pinned one"
                ),
                Err(err) => tracing::warn!(
                    vendor = ?runtime.vendor,
                    "no fixed Java build from the pinned vendor: {err}"
                ),
            }
            if fixed.is_none()
                && let Ok(mut known) = self.no_fixed_package.lock()
            {
                known.insert(key);
            }
        }

        match fixed {
            Some(fixed) => {
                tracing::info!(
                    from = %runtime.version,
                    to = %fixed.version,
                    path = %fixed.absolute_path,
                    "pinned Java build has known GC bugs; launching with a fixed one"
                );
                fixed
            }
            None => {
                tracing::warn!(
                    version = %runtime.version,
                    "pinned Java build has known GC bugs; keeping it, its vendor has no fixed one"
                );
                runtime
            }
        }
    }

    #[tracing::instrument(level = "debug", skip(self))]
    async fn best_recorded_for_major(
        &self,
        major: u32,
        native_ok: bool,
    ) -> JavaResult<Option<JavaRuntime>> {
        let preferred = vendors::default_vendor();

        let mut candidates: Vec<JavaRuntime> = self
            .list_runtimes()
            .await?
            .into_iter()
            .filter(|runtime| {
                runtime.major == major
                    && !platform::wrong_arch_for_game(&runtime.os_arch, native_ok)
            })
            .collect();

        candidates.sort_by_key(|a| std::cmp::Reverse(pick_order(a, &preferred)));

        for candidate in candidates {
            if let Some(valid) = self.revalidate(candidate).await? {
                return Ok(Some(valid));
            }
        }

        Ok(None)
    }

    async fn prefer_native(
        &self,
        runtime: JavaRuntime,
        native_ok: bool,
        search_system: bool,
        progress: Option<&GroupedProgressSession>,
    ) -> JavaRuntime {
        if !native_ok || platform::runs_natively(&runtime.os_arch) {
            return runtime;
        }
        self.install_native(&runtime, search_system, progress)
            .await
            .unwrap_or(runtime)
    }

    async fn locate_better(
        &self,
        major: u32,
        native_ok: bool,
        current: Option<&JavaRuntime>,
    ) -> JavaResult<Option<JavaRuntime>> {
        let located = crate::locate::locate_java().await?;
        self.register_located(&located).await?;
        let usable: Vec<_> = located
            .into_iter()
            .filter(|(_, info)| !platform::wrong_arch_for_game(&info.os_arch, native_ok))
            .collect();

        match crate::locate::best_for_major(&usable, major) {
            Some((path, info)) if current.is_none_or(|runtime| displaces(info, runtime)) => {
                self.persist(path, info).await.map(Some)
            }
            _ => Ok(None),
        }
    }

    async fn install_native(
        &self,
        current: &JavaRuntime,
        search_system: bool,
        progress: Option<&GroupedProgressSession>,
    ) -> Option<JavaRuntime> {
        static UNAVAILABLE: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());
        let major = current.major;
        // No vendor ships an ARM64 build that old for Windows
        let never_native = cfg!(windows) && major < 11;
        if never_native
            || HostTarget::native().arch == HostTarget::fallback_arch()
            || UNAVAILABLE.lock().unwrap().contains(&major)
        {
            return None;
        }

        if search_system {
            match self.locate_better(major, true, Some(current)).await {
                Ok(Some(native)) => return Some(native),
                Ok(None) => {}
                Err(err) => tracing::warn!(major, "could not scan for a native Java: {err}"),
            }
        }

        match self
            .download_for_arches(major, &[HostTarget::native().arch], true, progress)
            .await
        {
            Ok(runtime) => Some(runtime),
            Err(err) => {
                tracing::info!(major, "keeping the emulated Java runtime: {err}");
                UNAVAILABLE.lock().unwrap().insert(major);
                None
            }
        }
    }

    #[tracing::instrument(skip(self, progress))]
    pub async fn install_runtime(
        &self,
        major: u32,
        progress: Option<&GroupedProgressSession>,
    ) -> JavaResult<JavaRuntime> {
        self.download_and_register(major, true, progress).await
    }

    #[tracing::instrument(skip(self))]
    pub async fn install_runtime_from(
        &self,
        vendor: &JavaVendor,
        major: u32,
    ) -> JavaResult<JavaRuntime> {
        self.install_vendor_runtime(vendor, major, &runtime_arches(true), false, None)
            .await
    }

    #[tracing::instrument(level = "debug", skip(self, progress))]
    async fn install_vendor_runtime(
        &self,
        vendor: &JavaVendor,
        major: u32,
        arches: &[HostArch],
        fixed_only: bool,
        progress: Option<&GroupedProgressSession>,
    ) -> JavaResult<JavaRuntime> {
        let provider = provider_for_vendor(vendor).ok_or(JavaError::PackageNotFound { major })?;
        let package = provider
            .latest_package_by_major(major, arches, &self.net)
            .await?
            .filter(|package| !fixed_only || package_above_patch_floor(&package.java_version))
            .ok_or(JavaError::PackageNotFound { major })?;

        let owned = progress.is_none().then(|| {
            GroupedProgressSession::start(&self.events, format!("Installing Java {major}"))
        });
        let session = progress.or(owned.as_ref()).expect("session present");

        let executable = provider
            .install_package(&package, &self.net, &self.events, Some(session))
            .await?;

        self.register_checked(&executable, Some(major)).await
    }

    /// Java 22+ builds need macOS 11 for AWT, so on 10.x the game starts and
    /// then dies on `libawt.dylib`. Java 21 still runs older game versions
    /// there, so the swap is only offered when the game's `required_major`
    /// allows it. The app localizes this prompt by its choice ids
    pub async fn check_legacy_macos(
        &self,
        runtime: JavaRuntime,
        required_major: Option<u32>,
        native_ok: bool,
        search_system: bool,
    ) -> JavaResult<JavaRuntime> {
        if runtime.major <= LEGACY_MACOS_MAX_MAJOR || !crate::platform::is_legacy_macos() {
            return Ok(runtime);
        }

        let major = runtime.major;
        let can_downgrade =
            required_major.is_none_or(|required| required <= LEGACY_MACOS_MAX_MAJOR);
        let warning = format!(
            "Java {major} needs macOS 11 or newer for its graphics libraries, so the game will likely crash on startup."
        );
        let mut prompt = if can_downgrade {
            Prompt::new(
                "Java may crash on this macOS version",
                format!(
                    "{warning} Java {LEGACY_MACOS_MAX_MAJOR} works on older macOS. Use it for this launch? \
                     To stop seeing this, pick Java {LEGACY_MACOS_MAX_MAJOR} in this cluster's Java settings."
                ),
            )
            .option(
                Choice::primary(
                    LEGACY_MACOS_CHOICE_DOWNGRADE,
                    format!("Use Java {LEGACY_MACOS_MAX_MAJOR}"),
                ),
                true,
            )
        } else {
            Prompt::new(
                "Java may crash on this macOS version",
                format!(
                    "{warning} This version of the game needs a newer Java, so no older one can stand in."
                ),
            )
        };
        prompt = prompt
            .option(
                Choice::new(
                    LEGACY_MACOS_CHOICE_KEEP,
                    format!("Launch with Java {major}"),
                ),
                false,
            )
            .dismiss("Cancel");

        match self.events.ask(prompt).await? {
            Some(chosen) if chosen.value => {
                self.prepare(
                    LEGACY_MACOS_MAX_MAJOR,
                    native_ok,
                    search_system,
                    false,
                    None,
                )
                .await
            }
            Some(_) => Ok(runtime),
            None => Err(JavaError::Cancelled),
        }
    }

    async fn prompt_and_install(
        &self,
        major: u32,
        native_ok: bool,
        progress: Option<&GroupedProgressSession>,
    ) -> JavaResult<JavaRuntime> {
        let mut failure: Option<String> = None;
        loop {
            let chosen = self
                .events
                .ask(java_prompt(major, failure.as_deref()))
                .await?;
            let Some(chosen) = chosen else {
                return Err(JavaError::Cancelled);
            };

            let (source, result) = match chosen.value {
                JavaPromptAnswer::Download => match chosen.selection() {
                    Some(vendor) => {
                        let vendor = JavaVendor::from_str(vendor)
                            .unwrap_or_else(|_| JavaVendor::Other(vendor.to_string()));
                        let result = self
                            .install_vendor_runtime(
                                &vendor,
                                major,
                                &runtime_arches(native_ok),
                                false,
                                progress,
                            )
                            .await;
                        (vendor.to_string(), result)
                    }
                    None => (
                        "any vendor".to_string(),
                        self.download_and_register(major, native_ok, progress).await,
                    ),
                },
                JavaPromptAnswer::PickFolder => match chosen.folder() {
                    Some(folder) => {
                        let result = match resolve_java_executable(folder) {
                            Ok(executable) => self.register_checked(&executable, Some(major)).await,
                            Err(err) => Err(err),
                        };
                        (folder.display().to_string(), result)
                    }
                    None => return Err(JavaError::Cancelled),
                },
            };

            match result {
                Err(err) if asks_again_after(&err) => {
                    tracing::warn!(major, %source, "Java install failed, asking again: {err}");
                    failure = Some(install_failure(major, &source, &err));
                }
                result => return result,
            }
        }
    }

    #[tracing::instrument(level = "debug", skip(self, progress))]
    async fn download_and_register(
        &self,
        major: u32,
        native_ok: bool,
        progress: Option<&GroupedProgressSession>,
    ) -> JavaResult<JavaRuntime> {
        self.download_for_arches(major, &runtime_arches(native_ok), false, progress)
            .await
    }

    #[tracing::instrument(level = "debug", skip(self, progress))]
    async fn download_for_arches(
        &self,
        major: u32,
        arches: &[HostArch],
        fixed_only: bool,
        progress: Option<&GroupedProgressSession>,
    ) -> JavaResult<JavaRuntime> {
        let attempts: Vec<_> = arches
            .iter()
            .flat_map(|&arch| {
                vendors::runtime_providers()
                    .into_iter()
                    .map(move |p| (p, arch))
            })
            .collect();
        let mut query_err = None;
        let mut install_err = None;
        for (provider, arch) in attempts {
            let vendor = provider.vendor();

            let packages = match provider
                .list_arch_packages(Some(major), arch, &self.net)
                .await
            {
                Ok(packages) => packages,
                Err(err) => {
                    tracing::warn!(?vendor, major, "failed to query packages: {err}");
                    query_err = Some(err);
                    continue;
                }
            };
            let package = match packages
                .iter()
                .find(|p| p.java_version.first() == Some(&major))
                .or_else(|| packages.first())
                .filter(|p| !fixed_only || !numbers_below_patch_floor(&p.java_version))
            {
                Some(package) => package,
                None => {
                    tracing::warn!(?vendor, major, ?arch, "no packages found");
                    continue;
                }
            };

            tracing::info!(?vendor, major, ?arch, "downloading Java runtime");
            match provider
                .install_package(package, &self.net, &self.events, progress)
                .await
            {
                Ok(executable) => return self.register_checked(&executable, Some(major)).await,
                Err(err) if err.is_transient() => return Err(err),
                Err(err) => {
                    tracing::warn!(?vendor, major, "install failed: {err}");
                    install_err.get_or_insert(err);
                }
            }
        }

        Err(install_err
            .or(query_err)
            .unwrap_or(JavaError::PackageNotFound { major }))
    }

    #[tracing::instrument(level = "debug", skip(self))]
    async fn register_checked(
        &self,
        executable: &Path,
        expected_major: Option<u32>,
    ) -> JavaResult<JavaRuntime> {
        let info = checker::check_java_runtime(executable.display().to_string()).await?;
        let major = parse_major_version(&info.version)?;

        if let Some(expected) = expected_major
            && major != expected
        {
            return Err(JavaError::VersionMismatch {
                expected,
                found: major,
            });
        }

        self.persist(executable, &info).await
    }

    /// Skips anything that fails to probe a broken JDK must not abort the scan
    #[tracing::instrument(level = "debug", skip_all)]
    async fn register_located(&self, located: &[(PathBuf, JavaCheckInfo)]) -> JavaResult<()> {
        for (path, info) in located {
            if let Err(err) = self.persist(path, info).await {
                tracing::warn!(
                    path = %path.display(),
                    version = %info.version,
                    "skipping located Java runtime: {err}"
                );
            }
        }
        Ok(())
    }

    async fn persist(&self, executable: &Path, info: &JavaCheckInfo) -> JavaResult<JavaRuntime> {
        let runtime = JavaRuntime {
            absolute_path: executable.to_string_lossy().into_owned(),
            major: parse_major_version(&info.version)?,
            version: info.version.clone(),
            vendor: crate::install::installed_vendor(executable).unwrap_or_else(|| {
                JavaVendor::from_str(&info.vendor)
                    .unwrap_or_else(|_| JavaVendor::Other(info.vendor.clone()))
            }),
            os_arch: info.os_arch.clone(),
            is_jdk: info.is_jdk,
            probe_version: PROBE_VERSION,
            host: self.host.clone(),
        };

        Ok(self.store.upsert(&runtime).await?)
    }

    fn recorded_here(&self, runtime: &JavaRuntime) -> bool {
        Path::new(&runtime.absolute_path).is_absolute()
            && (runtime.host.is_empty() || runtime.host == self.host)
    }
}

fn usable_here(runtime: &JavaRuntime) -> bool {
    let path = Path::new(&runtime.absolute_path);
    path.is_absolute() && path.is_file()
}

fn asks_again_after(err: &JavaError) -> bool {
    !matches!(
        err,
        JavaError::Cancelled | JavaError::Events(_) | JavaError::Store(_)
    )
}

fn install_failure(major: u32, source: &str, err: &JavaError) -> String {
    let mut cause: &dyn std::error::Error = err;
    while let Some(next) = cause.source() {
        cause = next;
    }
    format!("Setting up Java {major} from {source} failed: {cause}")
}

fn java_prompt(major: u32, failure: Option<&str>) -> Prompt<JavaPromptAnswer> {
    let (title, body) = match failure {
        Some(failure) => ("Java setup failed", failure.to_string()),
        None => (
            "Java required",
            format!(
                "No Java {major} runtime was found. Download it automatically, choose an existing installation folder, or cancel?"
            ),
        ),
    };
    Prompt::new(title, body)
        .option(
            Choice::primary(JAVA_CHOICE_DOWNLOAD, "Download").picks_selection(JAVA_VENDOR_HINT),
            JavaPromptAnswer::Download,
        )
        .option(
            Choice::new(JAVA_CHOICE_FOLDER, "Choose folder")
                .picks_folder(format!("Select a Java {major} installation folder")),
            JavaPromptAnswer::PickFolder,
        )
        .dismiss("Cancel")
}

fn fixed_replacement_for(pin: &JavaRuntime, candidate: &JavaRuntime) -> bool {
    candidate.major == pin.major
        && candidate.vendor == pin.vendor
        && candidate.os_arch == pin.os_arch
        && candidate.is_jdk >= pin.is_jdk
        && !below_patch_floor(&candidate.version)
}

fn package_above_patch_floor(version: &[u32]) -> bool {
    version.len() > 1 && !numbers_below_patch_floor(version)
}

fn runtime_arches(native_ok: bool) -> Vec<HostArch> {
    if native_ok {
        HostTarget::runtime_arches()
    } else {
        vec![HostTarget::fallback_arch()]
    }
}

/// A located runtime displaces a recorded one by being a fixed build
/// first, a native one second and a JDK third
fn displaces(info: &JavaCheckInfo, runtime: &JavaRuntime) -> bool {
    (
        !below_patch_floor(&info.version),
        platform::runs_natively(&info.os_arch),
        info.is_jdk,
    ) > (
        !below_patch_floor(&runtime.version),
        platform::runs_natively(&runtime.os_arch),
        runtime.is_jdk,
    )
}

fn pick_order(runtime: &JavaRuntime, preferred: &JavaVendor) -> (bool, bool, bool, bool, Vec<u32>) {
    (
        !below_patch_floor(&runtime.version),
        platform::runs_natively(&runtime.os_arch),
        &runtime.vendor == preferred,
        runtime.is_jdk,
        version_key(&runtime.version),
    )
}

#[must_use]
pub(crate) fn below_patch_floor(version: &str) -> bool {
    parse_major_version(version).is_ok() && numbers_below_patch_floor(&version_key(version))
}

fn numbers_below_patch_floor(version: &[u32]) -> bool {
    PATCH_FLOORS
        .iter()
        .find(|(floor_major, _)| version.first() == Some(floor_major))
        .is_some_and(|(_, floor)| version < *floor)
}

/// `21.0.9` sorts above `21.0.12` as text which is backwards so the components
/// are compared as numbers Legacy `1.8.0_412` keeps its build as the last one
fn version_key(version: &str) -> Vec<u32> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse().ok())
        .collect()
}

fn provider_for_vendor(vendor: &JavaVendor) -> Option<Box<dyn vendors::JavaRuntimeProvider>> {
    vendors::runtime_providers()
        .into_iter()
        .find(|provider| &provider.vendor() == vendor)
}

/// Java 8 and earlier report `1.8.0_412` where the major is the *second*
/// component 9 and later report `21.0.3` where it is the first
pub(crate) fn parse_major_version(version: &str) -> Result<u32, JavaError> {
    if let Some(rest) = version.strip_prefix("1.") {
        let digit = rest.chars().next().ok_or_else(|| JavaError::ParseVersion {
            version: version.to_string(),
        })?;
        return digit.to_digit(10).ok_or_else(|| JavaError::ParseVersion {
            version: version.to_string(),
        });
    }

    // Early access builds report `28-beta` or `21-ea`
    let head = version
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap_or(version);
    head.parse::<u32>().map_err(|_| JavaError::ParseVersion {
        version: version.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_stale_probe_with_a_missing_executable_is_forgotten() {
        let store = crate::store::MemoryJavaStore::new();
        let runtime = JavaRuntime {
            absolute_path: "/oneclient/missing/bin/java".into(),
            major: 25,
            version: "25.0.5".into(),
            vendor: JavaVendor::Zulu,
            os_arch: "aarch64".into(),
            is_jdk: true,
            probe_version: PROBE_VERSION - 1,
            host: String::new(),
        };
        store.upsert(&runtime).await.unwrap();

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let net = RequestClient::new(oneclient_net::NetConfig::default()).unwrap();
        let service = JavaService::new(store.clone(), net, events);

        assert!(service.revalidate(runtime).await.unwrap().is_none());
        assert!(store.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_runtime_recorded_by_the_other_os_is_skipped_but_kept() {
        let foreign = if cfg!(windows) {
            "/mnt/shared/OneClient/metadata/java/zulu21-linux_x64/bin/java"
        } else {
            r"D:\OneClient\metadata\java\zulu21-win_x64\bin\javaw.exe"
        };
        let store = crate::store::MemoryJavaStore::new();
        let runtime = JavaRuntime {
            absolute_path: foreign.into(),
            major: 21,
            version: "21.0.5".into(),
            vendor: JavaVendor::Zulu,
            os_arch: "amd64".into(),
            is_jdk: true,
            probe_version: PROBE_VERSION - 1,
            host: String::new(),
        };
        store.upsert(&runtime).await.unwrap();

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let net = RequestClient::new(oneclient_net::NetConfig::default()).unwrap();
        let service = JavaService::new(store.clone(), net, events);

        assert!(service.list_runtimes().await.unwrap().is_empty());
        assert!(
            service
                .runtime_for_profile(Some(foreign))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(service.pinned_major(Some(foreign)).await.unwrap(), Some(21));
        assert_eq!(
            store.list().await.unwrap().len(),
            1,
            "the other OS still launches with it"
        );
    }

    fn hosted_service(store: Arc<crate::store::MemoryJavaStore>, host: &str) -> JavaService {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let net = RequestClient::new(oneclient_net::NetConfig::default()).unwrap();
        JavaService::new(store, net, EventBus::new(tx)).with_host(host)
    }

    fn recorded(path: &Path, host: &str) -> JavaRuntime {
        JavaRuntime {
            absolute_path: path.to_string_lossy().into_owned(),
            major: 21,
            version: "21.0.5".into(),
            vendor: JavaVendor::Zulu,
            os_arch: "amd64".into(),
            is_jdk: true,
            probe_version: PROBE_VERSION,
            host: host.into(),
        }
    }

    fn scratch_java(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oneclient-java-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("java");
        std::fs::write(&exe, b"").unwrap();
        exe
    }

    #[tokio::test]
    async fn a_missing_runtime_another_install_recorded_is_kept() {
        let missing = std::env::temp_dir().join("oneclient-java-other-host/bin/java");
        let store = crate::store::MemoryJavaStore::new();
        store
            .upsert(&JavaRuntime {
                probe_version: PROBE_VERSION - 1,
                ..recorded(&missing, "other-install")
            })
            .await
            .unwrap();
        let service = hosted_service(store.clone(), "this-install");

        assert!(service.list_runtimes().await.unwrap().is_empty());
        assert!(
            service
                .runtime_for_profile(Some(&missing.to_string_lossy()))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(store.list().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_install_without_an_id_keeps_runtimes_others_recorded() {
        let missing = std::env::temp_dir().join("oneclient-java-no-host/bin/java");
        let store = crate::store::MemoryJavaStore::new();
        store
            .upsert(&recorded(&missing, "other-install"))
            .await
            .unwrap();
        let service = hosted_service(store.clone(), "");

        assert!(service.list_runtimes().await.unwrap().is_empty());
        assert_eq!(store.list().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_missing_runtime_this_install_recorded_is_forgotten() {
        let missing = std::env::temp_dir().join("oneclient-java-this-host/bin/java");
        let store = crate::store::MemoryJavaStore::new();
        store
            .upsert(&JavaRuntime {
                probe_version: PROBE_VERSION - 1,
                ..recorded(&missing, "this-install")
            })
            .await
            .unwrap();
        let service = hosted_service(store.clone(), "this-install");

        assert!(service.list_runtimes().await.unwrap().is_empty());
        assert!(store.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_runtime_another_install_recorded_is_used_when_reachable() {
        let exe = scratch_java("reachable");
        let store = crate::store::MemoryJavaStore::new();
        store
            .upsert(&recorded(&exe, "other-install"))
            .await
            .unwrap();
        let service = hosted_service(store.clone(), "this-install");

        let listed = service.list_runtimes().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].host, "other-install",
            "using it does not take it over"
        );

        std::fs::remove_dir_all(exe.parent().unwrap()).ok();
    }

    #[tokio::test]
    async fn an_untagged_runtime_found_on_disk_is_tagged() {
        let exe = scratch_java("untagged");
        let store = crate::store::MemoryJavaStore::new();
        store.upsert(&recorded(&exe, "")).await.unwrap();
        let service = hosted_service(store.clone(), "this-install");

        service.list_runtimes().await.unwrap();
        assert_eq!(store.list().await.unwrap()[0].host, "this-install");

        std::fs::remove_dir_all(exe.parent().unwrap()).ok();
    }

    #[tokio::test]
    async fn a_current_probe_whose_folder_was_deleted_is_not_listed() {
        let dir = async_tempfile::TempDir::new().await.unwrap();
        let kept = dir.dir_path().join("kept").join("bin").join("java");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, b"").unwrap();
        let deleted = dir.dir_path().join("deleted").join("bin").join("java");

        let store = crate::store::MemoryJavaStore::new();
        for path in [&kept, &deleted] {
            store
                .upsert(&JavaRuntime {
                    absolute_path: path.to_string_lossy().into_owned(),
                    major: 25,
                    version: "25.0.5".into(),
                    vendor: JavaVendor::Microsoft,
                    os_arch: "x64".into(),
                    is_jdk: true,
                    probe_version: PROBE_VERSION,
                    host: String::new(),
                })
                .await
                .unwrap();
        }

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let net = RequestClient::new(oneclient_net::NetConfig::default()).unwrap();
        let service = JavaService::new(store.clone(), net, events);

        let kept = kept.to_string_lossy().into_owned();
        let listed: Vec<String> = service
            .list_runtimes()
            .await
            .unwrap()
            .into_iter()
            .map(|runtime| runtime.absolute_path)
            .collect();
        assert_eq!(listed, [kept.clone()]);
        let recorded: Vec<String> = store
            .list()
            .await
            .unwrap()
            .into_iter()
            .map(|runtime| runtime.absolute_path)
            .collect();
        assert_eq!(recorded, [kept]);
    }

    #[tokio::test]
    async fn a_failed_vendor_install_asks_again_instead_of_switching_vendor() {
        use oneclient_events::{Answer, Event, Notification};

        let store = crate::store::MemoryJavaStore::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let net = RequestClient::new(oneclient_net::NetConfig::default()).unwrap();
        let service = JavaService::new(store.clone(), net, events);

        let task = tokio::spawn(async move { service.prompt_and_install(21, true, None).await });

        let mut prompts = Vec::new();
        while let Some(event) = rx.recv().await {
            let Event::Notification(Notification::Prompt(request)) = event else {
                continue;
            };
            prompts.push((request.title.clone(), request.body.clone()));
            if prompts.len() == 1 {
                request
                    .reply
                    .send(Some(
                        Answer::new(JAVA_CHOICE_DOWNLOAD).with_selection("no-such-vendor"),
                    ))
                    .unwrap();
            } else {
                request.reply.send(None).unwrap();
                break;
            }
        }

        assert!(matches!(task.await.unwrap(), Err(JavaError::Cancelled)));
        assert_eq!(prompts[0].0, "Java required");
        assert_eq!(prompts[1].0, "Java setup failed");
        assert!(prompts[1].1.contains("no-such-vendor"), "{}", prompts[1].1);
        assert!(store.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_folder_without_java_asks_again() {
        use oneclient_events::{Answer, Event, Notification};

        let folder = std::env::temp_dir().join(format!("oneclient-no-java-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();

        let store = crate::store::MemoryJavaStore::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let net = RequestClient::new(oneclient_net::NetConfig::default()).unwrap();
        let service = JavaService::new(store.clone(), net, events);

        let task = tokio::spawn(async move { service.prompt_and_install(21, true, None).await });

        let mut prompts = Vec::new();
        while let Some(event) = rx.recv().await {
            let Event::Notification(Notification::Prompt(request)) = event else {
                continue;
            };
            prompts.push((request.title.clone(), request.body.clone()));
            if prompts.len() == 1 {
                request
                    .reply
                    .send(Some(
                        Answer::new(JAVA_CHOICE_FOLDER).with_folder(folder.clone()),
                    ))
                    .unwrap();
            } else {
                request.reply.send(None).unwrap();
                break;
            }
        }

        let _ = std::fs::remove_dir_all(&folder);
        assert!(matches!(task.await.unwrap(), Err(JavaError::Cancelled)));
        assert_eq!(prompts[1].0, "Java setup failed");
        assert!(
            prompts[1].1.contains(&folder.display().to_string()),
            "{}",
            prompts[1].1
        );
        assert!(store.list().await.unwrap().is_empty());
    }

    #[test]
    fn an_install_failure_names_its_root_cause() {
        let err = JavaError::ArchiveExtract {
            archive: "/very/long/path/to/OpenJDK21U-jdk_x64_windows_hotspot.zip".to_string(),
            source: std::io::Error::other("No space left on device"),
        };
        assert_eq!(
            install_failure(21, "Adoptium", &err),
            "Setting up Java 21 from Adoptium failed: No space left on device"
        );
    }

    #[test]
    fn store_failures_end_the_prompt_loop() {
        let store = JavaError::Store(crate::store::StoreError::new(std::io::Error::other("db")));
        assert!(!asks_again_after(&store));
        assert!(!asks_again_after(&JavaError::Cancelled));
        assert!(asks_again_after(&JavaError::PackageNotFound { major: 21 }));
    }

    #[test]
    fn legacy_versions_take_the_second_component() {
        assert_eq!(parse_major_version("1.8.0_412").unwrap(), 8);
        assert_eq!(parse_major_version("1.7.0").unwrap(), 7);
    }

    #[test]
    fn modern_versions_take_the_first() {
        assert_eq!(parse_major_version("21.0.3").unwrap(), 21);
        assert_eq!(parse_major_version("17").unwrap(), 17);
    }

    #[test]
    fn early_access_versions_take_the_leading_number() {
        assert_eq!(parse_major_version("28-beta").unwrap(), 28);
        assert_eq!(parse_major_version("21-ea").unwrap(), 21);
        assert_eq!(parse_major_version("17.0.1-internal").unwrap(), 17);
    }

    #[test]
    fn garbage_is_rejected_rather_than_defaulted() {
        assert!(parse_major_version("not-a-version").is_err());
        assert!(parse_major_version("1.x").is_err());
    }

    fn runtime(vendor: JavaVendor, version: &str, is_jdk: bool) -> JavaRuntime {
        JavaRuntime {
            absolute_path: format!("/java/{vendor}-{version}/bin/java"),
            major: parse_major_version(version).unwrap(),
            version: version.to_string(),
            vendor,
            os_arch: "x64".to_string(),
            is_jdk,
            probe_version: PROBE_VERSION,
            host: String::new(),
        }
    }

    /// Highest first the same way `best_recorded_for_major` sorts
    fn best(mut candidates: Vec<JavaRuntime>, preferred: &JavaVendor) -> JavaRuntime {
        candidates.sort_by_key(|a| std::cmp::Reverse(pick_order(a, preferred)));
        candidates.remove(0)
    }

    #[test]
    fn a_pin_is_only_replaced_by_its_own_vendor_arch_and_kind() {
        let pin = runtime(JavaVendor::GraalVm, "25.0.4", true);
        assert!(fixed_replacement_for(
            &pin,
            &runtime(JavaVendor::GraalVm, "25.0.5", true)
        ));
        assert!(!fixed_replacement_for(
            &pin,
            &runtime(JavaVendor::Microsoft, "25.0.5", true)
        ));
        assert!(!fixed_replacement_for(
            &pin,
            &runtime(JavaVendor::GraalVm, "25.0.4", true)
        ));
        assert!(!fixed_replacement_for(
            &pin,
            &runtime(JavaVendor::GraalVm, "25.0.5", false)
        ));
        let mut emulated = runtime(JavaVendor::GraalVm, "25.0.5", true);
        emulated.os_arch = "aarch64".to_string();
        assert!(!fixed_replacement_for(&pin, &emulated));
    }

    #[test]
    fn a_package_listing_only_the_major_is_not_taken_as_fixed() {
        assert!(!package_above_patch_floor(&[25]));
        assert!(!package_above_patch_floor(&[25, 0, 4]));
        assert!(package_above_patch_floor(&[25, 0, 5]));
    }

    #[test]
    fn patch_numbers_are_compared_as_numbers_not_as_text() {
        assert!(version_key("21.0.12") > version_key("21.0.9"));
        assert_eq!(version_key("1.8.0_412"), vec![1, 8, 0, 412]);
    }

    #[test]
    fn builds_below_the_patch_floor_are_flagged() {
        assert!(below_patch_floor("25"));
        assert!(below_patch_floor("25.0.2"));
        assert!(below_patch_floor("25.0.4"));
        assert!(!below_patch_floor("25.0.5"));
        assert!(!below_patch_floor("25.0.5.1"));
        assert!(!below_patch_floor("25.0.12"));
        assert!(!below_patch_floor("21.0.1"));
        assert!(!below_patch_floor("26"));
    }

    #[test]
    fn only_a_fixed_native_build_displaces_a_fixed_emulated_jdk() {
        let native = HostTarget::native().arch;
        let other = match native {
            HostArch::X86_64 => HostArch::Aarch64,
            _ => HostArch::X86_64,
        };
        let recorded = JavaRuntime {
            absolute_path: "/emulated/bin/java".into(),
            major: 25,
            version: "25.0.5".into(),
            vendor: JavaVendor::Zulu,
            os_arch: other.os_arch().into(),
            is_jdk: true,
            probe_version: PROBE_VERSION,
            host: String::new(),
        };
        let located = |version: &str, arch: HostArch, is_jdk| JavaCheckInfo {
            version: version.into(),
            vendor: "Azul Systems, Inc.".into(),
            os_arch: arch.os_arch().into(),
            is_jdk,
        };

        assert!(displaces(&located("25.0.5", native, true), &recorded));
        assert!(displaces(&located("25.0.5", native, false), &recorded));
        assert!(!displaces(&located("25.0.4", native, true), &recorded));
        assert!(!displaces(&located("25.0.6", other, true), &recorded));
    }

    #[test]
    fn package_versions_below_the_patch_floor_are_flagged() {
        assert!(numbers_below_patch_floor(&[25, 0, 4, 1]));
        assert!(!numbers_below_patch_floor(&[25, 0, 5]));
        assert!(!numbers_below_patch_floor(&[21]));
        assert!(!numbers_below_patch_floor(&[]));
    }

    #[test]
    fn a_fixed_build_beats_the_default_vendor_and_a_jdk() {
        let picked = best(
            vec![
                runtime(JavaVendor::Microsoft, "25.0.2", true),
                runtime(JavaVendor::Zulu, "25.0.5", false),
            ],
            &JavaVendor::Microsoft,
        );

        assert_eq!(picked.version, "25.0.5");
    }

    #[test]
    fn the_default_vendor_wins_even_against_a_newer_build() {
        let picked = best(
            vec![
                runtime(JavaVendor::Zulu, "21.0.99", true),
                runtime(JavaVendor::Microsoft, "21.0.1", true),
            ],
            &JavaVendor::Microsoft,
        );

        assert_eq!(picked.vendor, JavaVendor::Microsoft);
    }

    #[test]
    fn a_kit_beats_a_runtime_of_the_same_vendor() {
        let picked = best(
            vec![
                runtime(JavaVendor::Microsoft, "21.0.5", false),
                runtime(JavaVendor::Microsoft, "21.0.2", true),
            ],
            &JavaVendor::Microsoft,
        );

        assert!(picked.is_jdk);
    }

    /// Nothing from the preferred vendor means the ranking falls through to the
    /// newest build rather than to whatever the store happened to return
    #[test]
    fn without_the_default_vendor_the_newest_build_wins() {
        let picked = best(
            vec![
                runtime(JavaVendor::Zulu, "21.0.9", true),
                runtime(JavaVendor::Adoptium, "21.0.12", true),
            ],
            &JavaVendor::Microsoft,
        );

        assert_eq!(picked.version, "21.0.12");
    }
}
