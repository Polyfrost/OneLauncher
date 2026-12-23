use freya::prelude::*;
use oneclient_common::GameLoader;
use oneclient_content::packages::{ContentType, ProviderId};
use oneclient_core::clusters::Cluster;

use crate::components::{BundledInstallWarning, Button, PendingBundledInstall, centered_spinner};
use crate::hooks::{
    ClusterAction, VERSIONS_PAGE_SIZE, bundle_overrides_map, bundles_with_status_items,
    cluster_content_items, mutation_error, mutation_is_running, mutation_ok, query_error,
    settled_or_loading, use_cluster_mutation, use_clusters, use_dispatch, use_installs_snapshot,
    use_package_versions_when,
};
use crate::i18n::{t, tf};
use crate::install::IncompatibleMode;
use crate::state::InstallState;
use crate::view::app::ClusterPickerModal;
use crate::view::app::cluster::dialog;

use super::{
    DATAPACK_VERSION_LIMIT, InstallSource, Installed, WorldInstallPrompt, installed_map,
    ownership_ready, preferred_version, use_ownership_queries,
};

#[derive(Clone, PartialEq)]
pub(super) struct InstallRequest {
    pub project_id: String,
    pub project_name: String,
    pub version: Option<(String, String)>,
    /// A card only says Install, so it never swaps a version the instance already has
    pub keep_installed: bool,
}

#[derive(Clone, PartialEq)]
pub(super) struct BrowseInstallPicker {
    pub provider: ProviderId,
    pub content_type: ContentType,
    pub package_type: String,
    pub install: InstallRequest,
    pub on_close: EventHandler<()>,
}

impl Component for BrowseInstallPicker {
    fn render(&self) -> impl IntoElement {
        let mut target = use_state(|| None::<Cluster>);
        let clusters = settled_or_loading(&use_clusters());
        let only = clusters.map(|clusters| {
            clusters
                .iter()
                .filter(|cluster| {
                    super::browsable_type(&self.package_type, cluster) == self.package_type
                })
                // CurseForge can't list Ornithe builds, so the newest match would be a Forge one
                .filter(|cluster| {
                    cluster.mc_loader != GameLoader::Ornithe
                        || self.provider != ProviderId::CurseForge
                        || self.content_type != ContentType::Mod
                        || self.install.version.is_some()
                })
                .map(|cluster| cluster.id)
                .collect()
        });
        let on_close = self.on_close.clone();

        match target.read().clone() {
            None => ClusterPickerModal {
                selected: None,
                only,
                on_close,
                on_pick: (move |cluster| target.set(Some(cluster))).into(),
            }
            .into_element(),
            Some(cluster) => SelectedInstall {
                cluster,
                provider: self.provider,
                content_type: self.content_type,
                install: self.install.clone(),
                on_close,
                on_back: (move |()| target.set(None)).into(),
            }
            .into_element(),
        }
    }
}

#[derive(PartialEq)]
struct SelectedInstall {
    cluster: Cluster,
    provider: ProviderId,
    content_type: ContentType,
    install: InstallRequest,
    on_close: EventHandler<()>,
    on_back: EventHandler<()>,
}

#[derive(Clone, PartialEq)]
enum TargetIntent {
    AlreadyInstalled,
    OtherVersionEnabled,
    Enable(ClusterAction),
    BundleConflict(PendingBundledInstall),
    Install(String),
    /// This project is already being installed on the chosen instance
    Busy,
}

/// The card that opened the picker names no instance, so it can't tell. A data pack goes into a
/// world, and the same pack may be on its way into another one
fn installing_on(
    installs: &InstallState,
    kind: ContentType,
    cluster_id: i64,
    provider: ProviderId,
    project_id: &str,
) -> bool {
    kind != ContentType::DataPack && installs.is_installing(cluster_id, provider, project_id)
}

/// What to install on the chosen instance, once known. "Install latest" means the newest release
/// for that instance, and from then on goes like picking that release by hand.
fn resolved_request(
    install: &InstallRequest,
    latest: Option<&(String, String)>,
    installed: Option<&Installed>,
) -> Option<InstallRequest> {
    // A bundle pin that is only a version label can't be fetched. The newest release stands in,
    // as a picked release, so the bundle warning still asks first
    let label_pin = installed.is_some_and(|installed| {
        installed.source == InstallSource::Bundled
            && !installed.has_link()
            && installed.disabled_bundled().is_none()
            && installed
                .bundled_version
                .as_deref()
                .is_some_and(|pin| !oneclient_content::bundles::is_base62(pin))
    });
    if install.version.is_some() || (install.keep_installed && !label_pin) {
        return Some(install.clone());
    }
    latest.map(|latest| InstallRequest {
        version: Some(latest.clone()),
        ..install.clone()
    })
}

fn target_intent(
    request: &InstallRequest,
    provider: ProviderId,
    cluster_id: i64,
    installed: Option<&Installed>,
    version: Option<&str>,
) -> Option<TargetIntent> {
    if let Some(installed) = installed {
        if let Some((id, label)) = &request.version {
            if let Some(entry) = installed.disabled_bundled()
                && entry.version_id == *id
                && let Some(action) = entry.enable_action(cluster_id)
            {
                return Some(TargetIntent::Enable(action));
            }
            if let Some(version) = installed.find_version(id) {
                if version.bundle.is_some() && !version.enabled {
                    return Some(TargetIntent::OtherVersionEnabled);
                }
                return Some(if version.hash.is_none() {
                    TargetIntent::Install(id.clone())
                } else if let Some(action) = installed.disabled_manual(version, cluster_id) {
                    TargetIntent::Enable(action)
                } else if version.enabled {
                    TargetIntent::AlreadyInstalled
                } else {
                    TargetIntent::OtherVersionEnabled
                });
            }
            if installed.conflicts_with_bundle(id) {
                return Some(TargetIntent::BundleConflict(PendingBundledInstall {
                    cluster_id,
                    provider,
                    project_id: request.project_id.clone(),
                    version_id: id.clone(),
                    project_name: request.project_name.clone(),
                    version_label: label.clone(),
                    bundled_version: installed.bundled_version_label(),
                    incompatible: IncompatibleMode::Ask,
                }));
            }
        } else if installed.source == InstallSource::Bundled {
            if let Some(action) = installed
                .disabled_bundled()
                .and_then(|entry| entry.enable_action(cluster_id))
            {
                return Some(TargetIntent::Enable(action));
            }
            if installed.has_link() {
                return Some(TargetIntent::AlreadyInstalled);
            }
            // A label is not a release id the provider knows, so that falls through to the release
            if let Some(pin) = installed
                .bundled_version
                .as_ref()
                .filter(|pin| oneclient_content::bundles::is_base62(pin))
            {
                return Some(TargetIntent::Install(pin.clone()));
            }
        } else if installed.has_link() {
            let mut copies = installed.versions.iter().filter(|v| v.hash.is_some());
            let wanted = version
                .and_then(|id| installed.find_version(id))
                .filter(|entry| entry.hash.is_some());
            let Some(action) = wanted
                .or_else(|| copies.clone().next())
                .and_then(|entry| installed.disabled_manual(entry, cluster_id))
            else {
                return Some(TargetIntent::AlreadyInstalled);
            };
            // With several copies off and none of them the one this instance would get, which to
            // turn on is a guess. Installing is what was asked for
            if wanted.is_some() || copies.nth(1).is_none() {
                return Some(TargetIntent::Enable(action));
            }
        }
    }
    version.map(|version| TargetIntent::Install(version.to_string()))
}

impl Component for SelectedInstall {
    fn render(&self) -> impl IntoElement {
        let cluster_id = self.cluster.id;
        let provider = self.provider;
        let kind = self.content_type;
        let project_id = self.install.project_id.clone();
        let dispatch = use_dispatch();
        let enable = use_cluster_mutation();
        let mut pending_world = use_state(|| None::<String>);
        let mut pending_conflict = use_state(|| None::<PendingBundledInstall>);
        let mut followup = use_state(|| false);
        let mut started = use_state(|| false);
        // Set once an install was seen running here: afterwards the next one waits for a press, so a
        // failed or held back install is never repeated on its own
        let mut waited = use_state(|| false);
        let installs = use_installs_snapshot();
        // Our own install counts as running too once started
        let busy = !started() && installing_on(&installs, kind, cluster_id, provider, &project_id);
        if busy && !*waited.peek() {
            waited.set(true);
        }
        let latest = self.install.version.is_none();
        let versions = use_package_versions_when(
            latest,
            provider,
            project_id.clone(),
            Some(self.cluster.mc_version.clone()),
            (kind == ContentType::Mod).then_some(self.cluster.mc_loader),
            0,
            if kind == ContentType::DataPack {
                DATAPACK_VERSION_LIMIT
            } else {
                VERSIONS_PAGE_SIZE
            },
        );
        let ownership = use_ownership_queries(cluster_id, kind);
        let datapack = kind == ContentType::DataPack;
        let ownership_error = (!datapack).then(|| ownership.error()).flatten();
        let ownership_ready =
            ownership_ready(!datapack, ownership.is_busy(), ownership_error.is_some());
        let installed = if ownership_ready && !datapack {
            installed_map(
                cluster_content_items(&ownership.content),
                &bundles_with_status_items(&ownership.bundles),
                &bundle_overrides_map(&ownership.overrides),
            )
            .remove(&(provider, project_id.clone()))
        } else {
            None
        };
        let result = self
            .install
            .version
            .as_ref()
            .map(|version| Ok(version.clone()))
            .or_else(|| {
                if let Some(error) = query_error(&versions) {
                    return Some(Err(error));
                }
                settled_or_loading(&versions).map(|versions| {
                    // Knowing what is installed keeps a beta user off an older stable version
                    preferred_version(&versions.items, kind, installed.as_ref())
                        .map(|version| (version.version_id.clone(), version.version_number.clone()))
                        .ok_or_else(|| t("oneclient.browser.package.versions.none").to_string())
                })
            });
        let intent = if busy {
            Some(TargetIntent::Busy)
        } else {
            let version = result.as_ref().and_then(|value| value.as_ref().ok());
            resolved_request(&self.install, version, installed.as_ref())
                .filter(|_| ownership_ready)
                .and_then(|request| {
                    target_intent(
                        &request,
                        provider,
                        cluster_id,
                        installed.as_ref(),
                        version.map(|(id, _)| id.as_str()),
                    )
                })
        };
        let on_close = self.on_close.clone();
        let install_close = on_close.clone();
        let install_project = project_id.clone();
        let instance_name = self.cluster.display_name();
        let toast_instance = instance_name.clone();
        let press_dispatch = dispatch.clone();
        use_side_effect_with_deps(&intent, move |intent| {
            let Some(intent) = intent else { return };
            if *started.peek()
                || matches!(intent, TargetIntent::Enable(_) | TargetIntent::Busy)
                || (*waited.peek() && matches!(intent, TargetIntent::Install(_)))
            {
                return;
            }
            started.set(true);
            match intent {
                TargetIntent::OtherVersionEnabled => {
                    dispatch
                        .notify(t("oneclient.browser.install.other_version_enabled"))
                        .body(tf(
                            "oneclient.browser.install.other_version_enabled.body",
                            &[&toast_instance],
                        ))
                        .info()
                        .toast_only()
                        .send();
                    install_close.call(());
                }
                TargetIntent::AlreadyInstalled => {
                    dispatch
                        .notify(t("oneclient.browser.common.source.installed"))
                        .body(tf(
                            "oneclient.browser.install.already_installed",
                            &[&toast_instance],
                        ))
                        .info()
                        .toast_only()
                        .send();
                    install_close.call(());
                }
                TargetIntent::BundleConflict(warning) => {
                    pending_conflict.set(Some(warning.clone()));
                    followup.set(true);
                }
                TargetIntent::Install(version) if datapack => {
                    pending_world.set(Some(version.clone()));
                    followup.set(true);
                }
                TargetIntent::Install(version) => {
                    dispatch.install_package(
                        cluster_id,
                        provider,
                        install_project.clone(),
                        version.clone(),
                        None,
                        IncompatibleMode::Ask,
                    );
                    install_close.call(());
                }
                TargetIntent::Enable(_) | TargetIntent::Busy => {}
            }
        });
        let done =
            followup() && pending_world.read().is_none() && pending_conflict.read().is_none();
        let enabled = mutation_ok(&enable).is_some();
        let close_followup = on_close.clone();
        use_side_effect_with_deps(&(done, enabled), move |&(done, enabled)| {
            if done || enabled {
                close_followup.call(());
            }
        });

        if followup() {
            return rect()
                .maybe_child(
                    pending_world
                        .read()
                        .is_some()
                        .then_some(WorldInstallPrompt {
                            cluster_id,
                            provider,
                            project_id,
                            pending: pending_world,
                        }),
                )
                .child(BundledInstallWarning {
                    pending: pending_conflict,
                })
                .into_element();
        }

        let error = ownership_error.or_else(|| {
            intent
                .is_none()
                .then(|| result.and_then(Result::err))
                .flatten()
        });
        let running = mutation_is_running(&enable);
        let on_back = self.on_back.clone();
        let (body, control, primary) = match intent {
            Some(TargetIntent::Busy) => (
                instance_name,
                Some(centered_spinner(t("oneclient.browser.index.card.installing")).into_element()),
                Button::new()
                    .primary()
                    .enabled(false)
                    .text(t("oneclient.common.install")),
            ),
            Some(TargetIntent::Install(version)) if waited() && !datapack => {
                let install_project = project_id.clone();
                let close = self.on_close.clone();
                let button = Button::new()
                    .primary()
                    .enabled(!running)
                    .text(t("oneclient.common.install"))
                    .on_press(move |_| {
                        started.set(true);
                        press_dispatch.install_package(
                            cluster_id,
                            provider,
                            install_project.clone(),
                            version.clone(),
                            None,
                            IncompatibleMode::Ask,
                        );
                        close.call(());
                    });
                (
                    mutation_error(&enable).unwrap_or(instance_name),
                    None,
                    button,
                )
            }
            // A failed restore of a labelled pin: the newest release replaces it after the warning
            Some(TargetIntent::BundleConflict(warning)) if waited() => {
                let button = Button::new()
                    .primary()
                    .enabled(!running)
                    .text(t("oneclient.common.install"))
                    .on_press(move |_| {
                        pending_conflict.set(Some(warning.clone()));
                        followup.set(true);
                    });
                (
                    mutation_error(&enable).unwrap_or(instance_name),
                    None,
                    button,
                )
            }
            Some(TargetIntent::Enable(action)) => {
                let enables_bundled = installed
                    .as_ref()
                    .is_some_and(|installed| installed.enables_bundled(&action, cluster_id));
                let button = Button::new()
                    .primary()
                    .enabled(!running)
                    .text(if running {
                        t("oneclient.browser.common.enabling_ellipsis")
                    } else {
                        t("oneclient.browser.common.enable")
                    })
                    .on_press(move |_| {
                        started.set(true);
                        // A bundled mod whose download fails comes back as an install to retry
                        waited.set(true);
                        enable.mutate(action.clone());
                    });
                (
                    mutation_error(&enable).unwrap_or_else(|| {
                        tf(
                            if enables_bundled {
                                "oneclient.browser.install.enable_bundled"
                            } else {
                                "oneclient.browser.install.enable"
                            },
                            &[&self.install.project_name, &instance_name],
                        )
                    }),
                    None,
                    button,
                )
            }
            _ if error.is_some() => {
                let button = Button::new()
                    .primary()
                    .text(t("oneclient.common.retry"))
                    .on_press(move |_| {
                        if latest {
                            versions.invalidate();
                        }
                        ownership.retry();
                    });
                let change = Button::new()
                    .ghost()
                    .text(t("oneclient.browser.index.choose_instance"))
                    .on_press(move |_| on_back.call(()));
                (
                    error.unwrap_or_default(),
                    Some(change.into_element()),
                    button,
                )
            }
            _ => (
                instance_name,
                Some(centered_spinner(t("oneclient.browser.install.finding")).into_element()),
                Button::new()
                    .primary()
                    .enabled(false)
                    .text(t("oneclient.common.install")),
            ),
        };

        dialog(
            t("oneclient.common.install").to_string(),
            body,
            control,
            move || on_close.call(()),
            [
                Button::new()
                    .secondary()
                    // Closing leaves a running install alone, so it must not read as cancelling it
                    .text(if busy {
                        t("oneclient.common.close")
                    } else {
                        t("oneclient.common.cancel")
                    })
                    .on_press({
                        let close = self.on_close.clone();
                        move |_| close.call(())
                    })
                    .into_element(),
                primary.into_element(),
            ],
        )
        .into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::app::browser::{BundlePin, InstalledVersion};

    fn request(version: Option<&str>) -> InstallRequest {
        InstallRequest {
            project_id: "sodium".into(),
            project_name: "Sodium".into(),
            version: version.map(|id| (id.into(), format!("Version {id}"))),
            keep_installed: false,
        }
    }

    fn bundled(enabled: bool) -> Installed {
        Installed {
            source: InstallSource::Bundled,
            bundled_version: Some("1".into()),
            versions: vec![InstalledVersion {
                version_id: "1".into(),
                display_version: Some("One".into()),
                hash: enabled.then(|| "one".into()),
                enabled,
                source: InstallSource::Bundled,
                bundle: Some(BundlePin {
                    bundle_name: "test".into(),
                    package_id: "sodium".into(),
                    manifest_default: enabled,
                    removed: !enabled,
                }),
            }],
        }
    }

    #[test]
    fn an_install_running_on_the_chosen_instance_blocks_only_that_instance() {
        let mut installs = InstallState::default();
        installs.begin(3, ProviderId::Modrinth, "sodium".into());
        let busy = |installs: &InstallState, kind, cluster, project| {
            installing_on(installs, kind, cluster, ProviderId::Modrinth, project)
        };

        assert!(busy(&installs, ContentType::Mod, 3, "sodium"));
        assert!(!busy(&installs, ContentType::Mod, 4, "sodium"));
        assert!(!busy(&installs, ContentType::Mod, 3, "lithium"));
        // Another world can still take the same data pack
        assert!(!busy(&installs, ContentType::DataPack, 3, "sodium"));

        installs.finish(3, ProviderId::Modrinth, "sodium");
        assert!(!busy(&installs, ContentType::Mod, 3, "sodium"));
    }

    #[test]
    fn explicit_alternative_keeps_its_version_in_the_bundle_warning() {
        let target = target_intent(
            &request(Some("2")),
            ProviderId::Modrinth,
            3,
            Some(&bundled(true)),
            Some("2"),
        );
        let Some(TargetIntent::BundleConflict(warning)) = target else {
            panic!("expected a bundle warning");
        };
        assert_eq!(warning.version_id, "2");
        assert_eq!(warning.version_label, "Version 2");
        assert_eq!(warning.bundled_version.as_deref(), Some("One"));
    }

    #[test]
    fn enabled_bundle_pin_is_only_already_installed_when_linked() {
        let mut missing = bundled(true);
        missing.versions[0].hash = None;
        for version in [None, Some("1")] {
            for installed in [&missing, &bundled(true)] {
                let intent = target_intent(
                    &request(version),
                    ProviderId::Modrinth,
                    3,
                    Some(installed),
                    version.or(Some("2")),
                );
                if installed.has_link() {
                    assert!(matches!(intent, Some(TargetIntent::AlreadyInstalled)));
                } else {
                    assert!(matches!(intent, Some(TargetIntent::Install(id)) if id == "1"));
                }
            }
        }
    }

    #[test]
    fn disabled_bundled_version_can_be_enabled_for_latest_or_exact_requests() {
        let mut installed = bundled(true);
        installed.versions[0].enabled = false;
        for version in [None, Some("1")] {
            assert!(matches!(
                target_intent(
                    &request(version),
                    ProviderId::Modrinth,
                    3,
                    Some(&installed),
                    version
                ),
                Some(TargetIntent::Enable(
                    ClusterAction::SetArtifactEnabled {
                        cluster_id: 3,
                        enabled: true,
                        ref hash
                    }
                )) if hash == "one"
            ));
        }
    }

    #[test]
    fn removed_bundle_pin_uses_the_restore_action() {
        let installed = bundled(false);
        for version in [None, Some("1")] {
            assert!(matches!(
                target_intent(
                    &request(version),
                    ProviderId::Modrinth,
                    3,
                    Some(&installed),
                    version
                ),
                Some(TargetIntent::Enable(
                    ClusterAction::SetBundlePackageRemoved {
                        cluster_id: 3,
                        removed: false,
                        ..
                    }
                ))
            ));
        }
    }

    #[test]
    fn install_latest_warns_about_an_older_bundled_version() {
        let latest = ("2".to_string(), "Two".to_string());
        assert!(resolved_request(&request(None), None, None).is_none());
        let resolved = resolved_request(&request(None), Some(&latest), None).unwrap();
        assert!(matches!(
            target_intent(
                &resolved,
                ProviderId::Modrinth,
                3,
                Some(&bundled(true)),
                Some("2")
            ),
            Some(TargetIntent::BundleConflict(warning)) if warning.version_label == "Two"
        ));
    }

    #[test]
    fn a_card_install_over_a_labelled_bundle_pin_asks_first() {
        let mut installed = bundled(true);
        installed.bundled_version = Some("0.5.8".into());
        installed.versions[0].version_id = "0.5.8".into();
        installed.versions[0].hash = None;
        let card = InstallRequest {
            keep_installed: true,
            ..request(None)
        };
        let latest = ("2".to_string(), "Two".to_string());

        let resolved = resolved_request(&card, Some(&latest), Some(&installed)).unwrap();
        assert!(matches!(
            target_intent(
                &resolved,
                ProviderId::Modrinth,
                3,
                Some(&installed),
                Some("2")
            ),
            Some(TargetIntent::BundleConflict(warning))
                if warning.version_id == "2" && warning.version_label == "Two"
        ));
    }

    #[test]
    fn a_disabled_copy_is_not_reported_as_installed_while_another_runs() {
        let mut installed = bundled(true);
        let mut manual = installed.versions[0].clone();
        manual.version_id = "2".into();
        manual.bundle = None;
        manual.enabled = false;
        installed.versions.push(manual);
        assert!(matches!(
            target_intent(
                &request(Some("2")),
                ProviderId::Modrinth,
                3,
                Some(&installed),
                Some("2")
            ),
            Some(TargetIntent::OtherVersionEnabled)
        ));
    }

    #[test]
    fn a_card_keeps_the_installed_version_and_install_latest_updates_it() {
        let mut installed = bundled(true);
        installed.source = InstallSource::Manual;
        installed.bundled_version = None;
        installed.versions[0].bundle = None;
        let intent = |keep_installed, installed: &Installed| {
            let request = resolved_request(
                &InstallRequest {
                    keep_installed,
                    ..request(None)
                },
                Some(&("2".into(), "Two".into())),
                Some(installed),
            )
            .unwrap();
            target_intent(
                &request,
                ProviderId::Modrinth,
                3,
                Some(installed),
                Some("2"),
            )
        };
        assert!(matches!(
            intent(true, &installed),
            Some(TargetIntent::AlreadyInstalled)
        ));
        assert!(matches!(intent(false, &installed), Some(TargetIntent::Install(id)) if id == "2"));
        installed.versions[0].enabled = false;
        assert!(matches!(
            intent(true, &installed),
            Some(TargetIntent::Enable(_))
        ));

        let mut newer = installed.versions[0].clone();
        newer.version_id = "2".into();
        newer.hash = Some("newer".into());
        installed.versions.push(newer);
        assert!(matches!(
            target_intent(
                &InstallRequest {
                    keep_installed: true,
                    ..request(None)
                },
                ProviderId::Modrinth,
                3,
                Some(&installed),
                Some("3")
            ),
            Some(TargetIntent::Install(id)) if id == "3"
        ));
        // Which copy to turn on depends on the lookup, so nothing is offered before it
        assert!(
            target_intent(
                &InstallRequest {
                    keep_installed: true,
                    ..request(None)
                },
                ProviderId::Modrinth,
                3,
                Some(&installed),
                None
            )
            .is_none()
        );
        assert!(matches!(
            intent(true, &installed),
            Some(TargetIntent::Enable(ClusterAction::SetArtifactEnabled { hash, .. })) if hash == "newer"
        ));
    }

    #[test]
    fn a_package_turned_off_by_hand_can_be_turned_back_on() {
        let mut installed = bundled(true);
        installed.source = InstallSource::Manual;
        installed.bundled_version = None;
        installed.versions[0].bundle = None;
        installed.versions[0].enabled = false;
        for requested in [None, Some("1")] {
            assert!(matches!(
                target_intent(
                    &request(requested),
                    ProviderId::Modrinth,
                    3,
                    Some(&installed),
                    Some("1")
                ),
                Some(TargetIntent::Enable(ClusterAction::SetArtifactEnabled {
                    enabled: true,
                    ..
                }))
            ));
        }
    }

    #[test]
    fn a_manual_copy_beside_an_off_bundle_is_not_called_bundled() {
        let mut installed = bundled(false);
        installed.versions.push(InstalledVersion {
            version_id: "2".into(),
            display_version: None,
            hash: Some("two".into()),
            enabled: false,
            source: InstallSource::Manual,
            bundle: None,
        });
        for (id, from_bundle) in [("1", true), ("2", false)] {
            let intent = target_intent(
                &request(Some(id)),
                ProviderId::Modrinth,
                3,
                Some(&installed),
                Some(id),
            );
            let Some(TargetIntent::Enable(action)) = intent else {
                panic!("version {id} should be offered to be turned on");
            };
            assert_eq!(installed.enables_bundled(&action, 3), from_bundle);
        }
    }

    #[test]
    fn an_exact_disabled_bundle_pin_does_not_enable_a_second_copy() {
        let mut installed = bundled(false);
        installed.versions.push(InstalledVersion {
            version_id: "2".into(),
            display_version: None,
            hash: Some("two".into()),
            enabled: true,
            source: InstallSource::Manual,
            bundle: None,
        });

        assert!(matches!(
            target_intent(
                &request(Some("1")),
                ProviderId::Modrinth,
                3,
                Some(&installed),
                Some("1")
            ),
            Some(TargetIntent::OtherVersionEnabled)
        ));
    }
}
