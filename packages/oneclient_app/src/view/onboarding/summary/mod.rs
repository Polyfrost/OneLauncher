use freya::prelude::*;
use freya::router::RouterContext;
use oneclient_core::clusters::Cluster;
use oneclient_core::images::BACKGROUND_IMAGE_EDGE;
use oneclient_core::{ImportTarget, MigrationSource, Part, SentryExclusion};
use oneclient_db::models::OverrideType;

use crate::components::ART_PREVIEW_EDGE;
use crate::hooks::{
    Actions, ClusterBundles, ExternalImportJob, cluster_art_url, external_launchers,
    feature_support, invalidate_cluster_queries, migration_detection, onboarding_bundles_items,
    try_default_account, use_current_account, use_dispatch, use_external_launchers,
    use_import_feature_support, use_migration, use_onboarding_bundles, use_onboarding_selection,
    use_settings_snapshot,
};
use crate::i18n::{t, tf};
use crate::routes::Route;
use crate::theme::theme_display_name;
use crate::utils::{home_cluster, sort_clusters_for_home};
use crate::view::onboarding::import::plan::SourcePlan;
use crate::view::onboarding::import::sources::install_label;
use crate::view::onboarding::{
    ImportPlan, PlannedImport, bundle_plan, left_out_by_source, matching_new_cluster_id,
    onboarding_sources, part_label, planned_imports, use_onboarding_flow,
};

mod view;
use view::{SummaryView, summary_view};

#[derive(Clone, PartialEq)]
struct ClusterPlan {
    cluster_id: i64,
    /// `(bundle_name, package_id, override)` for every file whose fate differs from the manifest default
    overrides: Vec<(String, String, OverrideType)>,
    choices: Vec<(String, bool)>,
}

#[derive(PartialEq)]
pub struct OnboardingSummary;

impl Component for OnboardingSummary {
    fn render(&self) -> impl IntoElement {
        let dispatch = use_dispatch();
        let bundles_query = use_onboarding_bundles();
        let migration_query = use_migration();
        let imports_query = use_external_launchers();
        let selection = use_onboarding_selection();
        let settings = use_settings_snapshot().settings;
        let account_query = use_current_account();

        let selected_state = selection.selected;
        let mut attempted = use_state(|| false);
        let mut finishing = use_state(|| false);
        let mut failure = use_state(|| None::<String>);

        let loaded = onboarding_bundles_items(&bundles_query);
        let ready = loaded.is_some();
        let items = loaded.unwrap_or_default();
        let selected = selected_state.read().clone();
        let language = selection.language.read().clone();
        let reduce_motion = *selection.reduce_motion.read();
        let account_name = try_default_account(&account_query)
            .map(|account| account.username.clone())
            .unwrap_or_else(|| t("oneclient.onboarding.summary.not_signed_in").to_string());

        let import_dispatch = dispatch.clone();
        let import_folder = selection.import_folder;
        let import_dedicated = selection.import_dedicated;
        // Only when this run showed the migration step; the import step
        // covers a plain `.minecraft` otherwise
        let flow = use_onboarding_flow();
        let import_detection = migration_detection(&migration_query).filter(|_| flow.migration);

        let migration_summary = import_detection.as_ref().map(|detection| {
            let source_name = detection.source.display_name().to_string();
            let is_vanilla = detection.source == MigrationSource::Vanilla;
            match import_folder.read().clone() {
                Some(folder) => {
                    let dedicated = !is_vanilla
                        && *import_dedicated.read()
                        && detection
                            .instances
                            .iter()
                            .find(|c| c.folder_name == folder)
                            .and_then(|inst| matching_new_cluster_id(inst, &items))
                            .is_some();
                    let target = if dedicated {
                        t("oneclient.onboarding.migration.target.dedicated.title")
                    } else {
                        t("oneclient.onboarding.migration.target.shared.title")
                    };
                    let files = if is_vanilla {
                        t("oneclient.onboarding.summary.minecraft_folder").to_string()
                    } else {
                        folder
                    };
                    (source_name, files, target.to_string())
                }
                None => (
                    source_name,
                    t("oneclient.onboarding.summary.no_files").to_string(),
                    String::new(),
                ),
            }
        });

        let import_sources = onboarding_sources(
            external_launchers(&imports_query),
            &selection.import_extra.read(),
        );
        let import_plan = selection.import_plan.read().clone();
        let candidates: Vec<oneclient_core::ExternalInstance> = import_sources
            .iter()
            .flat_map(|d| d.instances.iter().cloned())
            .collect();
        // Re-renders when the bundle catalog syncs, so the check runs again
        let _launcher = crate::hooks::use_launcher();
        let revision = crate::launcher::state().map_or(0, |state| state.bundles.catalog_revision());
        let support_query = use_import_feature_support(&candidates, revision);
        let planned = planned_imports(&import_plan, &import_sources, &items, &|instance| {
            feature_support(&support_query, instance)
        });
        let import_rows = import_rows(&planned, &import_plan);
        let import_jobs: Vec<ExternalImportJob> = planned
            .iter()
            .map(|planned| {
                let mut job = ExternalImportJob::as_is(planned.instance.clone());
                job.choices.into_cluster = planned.into.map(|cb| cb.cluster.id);
                job.choices.parts = planned.parts;
                job.choices.leave_out = planned.leave_out.clone();
                job.choices.skip = planned.skip.clone();
                job.features = planned.features.clone();
                job
            })
            .collect();

        let finish_items = items.clone();
        let finish_versions = seen_versions(&items);
        let finish_dispatch = dispatch.clone();
        let continue_versions = finish_versions.clone();
        let continue_dispatch = dispatch;

        summary_view(
            SummaryView {
                items: &items,
                selected: &selected,
                language: &language,
                theme: theme_display_name(&settings.theme),
                reduce_motion,
                parallax: settings.dynamic_background_enabled,
                account_name,
                migration: migration_summary,
                imports: import_rows,
                ready,
                finishing: *finishing.read(),
                failure: failure.read().clone(),
            },
            move |_| {
                if *finishing.peek() {
                    return;
                }

                if !*attempted.peek() {
                    if let (Some(detection), Some(folder)) =
                        (import_detection.as_ref(), import_folder.peek().clone())
                    {
                        let target = if detection.source != MigrationSource::Vanilla
                            && *import_dedicated.peek()
                        {
                            detection
                                .instances
                                .iter()
                                .find(|c| c.folder_name == folder)
                                .and_then(|inst| matching_new_cluster_id(inst, &finish_items))
                                .map(|new_cluster_id| ImportTarget::Dedicated { new_cluster_id })
                                .unwrap_or(ImportTarget::Shared)
                        } else {
                            ImportTarget::Shared
                        };
                        import_dispatch.import_launcher(
                            detection.source,
                            folder,
                            target,
                            import_jobs.clone(),
                        );
                    } else {
                        // Runs in the background after setup, one profile at
                        // a time, with its own progress and a note when done
                        import_dispatch.import_external_instances(import_jobs.clone());
                    }
                    attempted.set(true);
                }

                failure.set(None);
                finishing.set(true);
                finish_setup(
                    build_plans(&finish_items, &selected_state.peek()),
                    finish_versions.clone(),
                    finish_dispatch.clone(),
                    finishing,
                    failure,
                );
            },
            move |_| {
                if *finishing.peek() {
                    return;
                }
                finishing.set(true);
                // Leaves the manifest defaults in place the picks are already lost
                finish_setup(
                    Vec::new(),
                    continue_versions.clone(),
                    continue_dispatch.clone(),
                    finishing,
                    failure,
                );
            },
        )
        .into_element()
    }
}

/// What the summary lists under "Coming with you", source by source in
/// the order they were brought over, so each one's story is in one place:
/// its main versions, "From Prism Launcher" with its new instances, and
/// what it left behind
pub(super) fn import_rows(
    planned: &[PlannedImport<'_>],
    plan: &ImportPlan,
) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = Vec::new();
    let left_out = left_out_by_source(plan);
    let bringing: Vec<&SourcePlan> = plan
        .finished()
        .filter(|source| planned.iter().any(|j| j.source == source.id))
        .collect();
    for source in &bringing {
        let jobs: Vec<&PlannedImport<'_>> =
            planned.iter().filter(|j| j.source == source.id).collect();
        let name = source_label(source, &bringing);
        // Most recently played first
        for job in jobs.iter().rev() {
            if let Some(target) = job.into {
                rows.push((
                    job.instance.name.clone(),
                    tf(
                        "oneclient.onboarding.summary.imports.main",
                        &[&target.cluster.mc_version],
                    ),
                ));
            }
        }
        let own: Vec<&&PlannedImport<'_>> = jobs.iter().filter(|j| j.into.is_none()).collect();
        if !own.is_empty() {
            // Only features known to be there count as coming; the rest are
            // said apart below, as asked for
            let with = own
                .iter()
                .filter(|j| j.features.is_some() && j.features_confirmed)
                .count();
            let count = if own.len() == 1 {
                t("oneclient.onboarding.summary.imports.new.one").to_string()
            } else {
                tf(
                    "oneclient.onboarding.summary.imports.new.other",
                    &[&own.len()],
                )
            };
            let value = if with > 0 {
                tf(
                    "oneclient.onboarding.summary.imports.with_features",
                    &[&count, &with],
                )
            } else {
                count
            };
            rows.push((
                tf("oneclient.onboarding.summary.imports.from", &[&name]),
                value,
            ));
            // Asked for while availability could not be checked: setup
            // tries, and says so if they can't be added
            let unconfirmed: Vec<&&&PlannedImport<'_>> = own
                .iter()
                .filter(|j| j.features.is_some() && !j.features_confirmed)
                .collect();
            if let Some(only) = unconfirmed.first().filter(|_| unconfirmed.len() == 1) {
                rows.push((
                    only.instance.name.clone(),
                    t("oneclient.onboarding.summary.imports.features_unconfirmed").to_string(),
                ));
            } else if !unconfirmed.is_empty() {
                rows.push((
                    tf(
                        "oneclient.onboarding.import.instances.other",
                        &[&unconfirmed.len()],
                    ),
                    t("oneclient.onboarding.summary.imports.features_unconfirmed").to_string(),
                ));
            }
        }
        let mut behind: Vec<String> = left_out
            .iter()
            .filter(|(id, _)| *id == source.id)
            .map(|(_, parts)| parts_list(parts, source.launcher))
            .collect();
        // A OneClient version keeps its own mods; said already when the
        // player left every mod out
        let all_mods_out = left_out
            .iter()
            .any(|(id, parts)| *id == source.id && parts.contains(&Part::Mods));
        let replaced: usize = jobs
            .iter()
            .filter(|j| j.into.is_some())
            .map(|j| j.instance.hints.mods)
            .sum();
        if replaced > 0 && !all_mods_out {
            behind.push(if replaced == 1 {
                t("oneclient.onboarding.summary.imports.mods_replaced.one").to_string()
            } else {
                tf(
                    "oneclient.onboarding.summary.imports.mods_replaced.other",
                    &[&replaced],
                )
            });
        }
        if source.skip_mods.len() == 1 {
            behind.push(t("oneclient.onboarding.summary.imports.mods_left.one").to_string());
        } else if !source.skip_mods.is_empty() {
            behind.push(tf(
                "oneclient.onboarding.summary.imports.mods_left.other",
                &[&source.skip_mods.len()],
            ));
        }
        if source.leaves_some_other() {
            behind.push(t("oneclient.onboarding.summary.imports.some_files").to_string());
        }
        if !behind.is_empty() {
            rows.push((
                tf("oneclient.onboarding.summary.imports.left_behind", &[&name]),
                behind.join(", "),
            ));
        }
    }
    rows
}

/// "Prism Launcher"; "Prism Launcher (PrismLauncher-2)" when two installs
/// of the same launcher are both coming
fn source_label(source: &SourcePlan, bringing: &[&SourcePlan]) -> String {
    let twins = bringing
        .iter()
        .filter(|s| s.launcher == source.launcher)
        .count()
        > 1;
    install_label(source.launcher, &source.id, twins)
}

/// "Screenshots, replays": the first part as it is named, the rest in
/// sentence case
pub(crate) fn parts_list(
    parts: &[oneclient_core::Part],
    launcher: oneclient_core::ExternalLauncher,
) -> String {
    parts
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let name = part_label(*p, launcher);
            if i == 0 {
                return name;
            }
            let mut chars = name.chars();
            match chars.next() {
                // Keep names that start with a name ("Lunar Client HUD")
                Some(first) if !name.starts_with(launcher.display_name()) => {
                    first.to_lowercase().chain(chars).collect()
                }
                _ => name,
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn build_plans(
    items: &[ClusterBundles],
    selected: &std::collections::HashSet<String>,
) -> Vec<ClusterPlan> {
    items
        .iter()
        .map(|cb| {
            let (overrides, choices) = bundle_plan(cb.cluster.id, &cb.archives, selected);
            ClusterPlan {
                cluster_id: cb.cluster.id,
                overrides,
                choices,
            }
        })
        .collect()
}

fn seen_versions(items: &[ClusterBundles]) -> Vec<String> {
    let mut versions: Vec<String> = items
        .iter()
        .map(|cb| cb.cluster.mc_version.clone())
        .collect();

    versions.sort();
    versions.dedup();
    versions
}

/// The bundle picks are written nowhere else so a failure has to stop the run rather than drop them silently
fn finish_setup(
    plans: Vec<ClusterPlan>,
    versions: Vec<String>,
    dispatch: Actions,
    mut finishing: State<bool>,
    mut failure: State<Option<String>>,
) {
    spawn(async move {
        for plan in &plans {
            if let Err(err) = apply_overrides(plan).await {
                // Expected failures (a busy or unwritable database) are not crashes warn! is a breadcrumb error! reports to Sentry
                if err.is_sentry_excluded() {
                    tracing::warn!(
                        cluster_id = plan.cluster_id,
                        "saving package choices failed (expected): {err}"
                    );
                } else {
                    tracing::error!(
                        cluster_id = plan.cluster_id,
                        "saving package choices failed: {err}"
                    );
                }
                failure.set(Some(err.to_string()));
                finishing.set(false);
                return;
            }
        }

        invalidate_cluster_queries().await;

        let _ = tokio::time::timeout(std::time::Duration::from_secs(30), warm_home_art()).await;

        for version in versions {
            dispatch.record_seen_version(version);
        }

        dispatch.mark_onboarding_seen();
        let _ = RouterContext::get().replace(Route::Home {});
    });
}

const HOME_ART_CLUSTERS: usize = 3;

async fn warm_home_art() {
    let Ok(state) = crate::launcher::state() else {
        return;
    };
    let clusters = match state.clusters.list().await {
        Ok(clusters) => clusters,
        Err(err) => {
            tracing::debug!("could not list clusters to warm home art: {err}");
            return;
        }
    };

    let meta_url_base = &state.services.requester.config().meta_url_base;
    let (list, arts) = tokio::join!(
        state.versions.metadata(meta_url_base),
        state.versions.arts(meta_url_base),
    );
    let art_url = |cluster: &Cluster| {
        cluster
            .cover_file()
            .is_none()
            .then(|| cluster_art_url(cluster, &list, &arts))
            .flatten()
    };

    let background = home_cluster(&clusters, None).and_then(art_url);
    let mut warms: Vec<(String, &[u32])> = sort_clusters_for_home(clusters.clone())
        .iter()
        .take(HOME_ART_CLUSTERS)
        .filter_map(art_url)
        .filter(|url| Some(url) != background.as_ref())
        .map(|url| (url, &[ART_PREVIEW_EDGE][..]))
        .collect();
    warms.sort();
    warms.dedup();
    warms.extend(background.map(|url| (url, &[ART_PREVIEW_EDGE, BACKGROUND_IMAGE_EDGE][..])));

    let net = &state.services.requester;
    let results = futures_util::future::join_all(
        warms
            .iter()
            .map(|(url, edges)| state.images.prefetch(net, url, edges)),
    )
    .await;
    for ((url, _), result) in warms.iter().zip(results) {
        if let Err(err) = result {
            tracing::debug!("home art warm failed for {url}: {err}");
        }
    }
}

async fn apply_overrides(plan: &ClusterPlan) -> oneclient_core::LauncherResult<()> {
    let state = crate::launcher::state()?;
    oneclient_core::set_bundle_package_overrides(
        plan.cluster_id,
        &plan.overrides,
        &state.services.content(),
    )
    .await?;
    oneclient_content::bundles::set_bundle_choices(
        plan.cluster_id,
        &plan.choices,
        &state.services.content(),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::onboarding::pkg_key;
    use crate::view::onboarding::test_support::{archive, cluster, file};
    use oneclient_core::BundleArchive;
    use std::collections::HashSet;

    fn skyblock() -> BundleArchive {
        archive(
            "SkyBlock",
            false,
            vec![
                file("skyblock-main", true, false),
                file("skycubed", false, false),
                file("sb-dep", true, true),
            ],
        )
    }

    fn items(archives: Vec<BundleArchive>) -> Vec<ClusterBundles> {
        vec![ClusterBundles {
            cluster: cluster(1),
            archives,
        }]
    }

    fn keys(archive: &BundleArchive, pids: &[&str]) -> HashSet<String> {
        pids.iter()
            .map(|p| pkg_key(1, &archive.manifest.name, p))
            .collect()
    }

    #[test]
    fn declining_a_bundle_removes_its_visible_and_hidden_files() {
        let sb = skyblock();
        let plans = build_plans(&items(vec![sb.clone()]), &HashSet::new());

        let ov = &plans[0].overrides;
        // The hidden dependency must be dropped too or it installs anyway
        assert!(ov.contains(&(
            sb.manifest.name.clone(),
            "sb-dep".to_string(),
            OverrideType::Removed
        )));
        assert!(ov.contains(&(
            sb.manifest.name.clone(),
            "skyblock-main".to_string(),
            OverrideType::Removed
        )));
        assert!(!ov.iter().any(|(_, pid, _)| pid == "skycubed"));
    }

    #[test]
    fn accepting_a_bundle_records_nothing_for_its_defaults() {
        let sb = skyblock();
        let selected = keys(&sb, &["skyblock-main"]);
        let plans = build_plans(&items(vec![sb.clone()]), &selected);

        assert!(plans[0].overrides.is_empty());
    }

    #[test]
    fn opting_into_an_extra_writes_enabled() {
        let sb = skyblock();
        let selected = keys(&sb, &["skyblock-main", "skycubed"]);
        let plans = build_plans(&items(vec![sb.clone()]), &selected);

        assert_eq!(
            plans[0].overrides,
            vec![(
                sb.manifest.name.clone(),
                "skycubed".to_string(),
                OverrideType::Enabled
            )]
        );
    }

    #[test]
    fn an_extra_alone_still_keeps_hidden_dependencies() {
        let sb = skyblock();
        let selected = keys(&sb, &["skycubed"]);
        let plans = build_plans(&items(vec![sb.clone()]), &selected);
        let ov = &plans[0].overrides;

        assert!(ov.contains(&(
            sb.manifest.name.clone(),
            "skycubed".to_string(),
            OverrideType::Enabled
        )));
        assert!(!ov.iter().any(|(_, pid, _)| pid == "sb-dep"));
        assert!(ov.contains(&(
            sb.manifest.name.clone(),
            "skyblock-main".to_string(),
            OverrideType::Disabled
        )));
    }

    #[test]
    fn rejections_are_removed_never_disabled() {
        let plans = build_plans(&items(vec![skyblock()]), &HashSet::new());

        assert!(
            !plans[0]
                .overrides
                .iter()
                .any(|(_, _, ty)| *ty == OverrideType::Disabled)
        );
    }

    #[test]
    fn per_cluster_choices_are_independent() {
        let sb = skyblock();
        let both = vec![
            ClusterBundles {
                cluster: cluster(1),
                archives: vec![sb.clone()],
            },
            ClusterBundles {
                cluster: cluster(2),
                archives: vec![sb.clone()],
            },
        ];
        let selected: HashSet<String> = [pkg_key(1, &sb.manifest.name, "skyblock-main")].into();
        let plans = build_plans(&both, &selected);

        assert!(plans[0].overrides.is_empty());
        assert!(
            plans[1]
                .overrides
                .iter()
                .any(|(_, pid, ty)| pid == "skyblock-main" && *ty == OverrideType::Removed)
        );
    }

    mod imports {
        use super::super::import_rows;
        use crate::hooks::ClusterBundles;
        use crate::view::onboarding::import::plan::ImportPlan;
        use crate::view::onboarding::planned_imports;
        use crate::view::onboarding::test_support::cluster;
        use oneclient_common::domain::GameLoader;
        use oneclient_core::{ExternalDetection, ExternalInstance, ExternalLauncher};
        use std::path::PathBuf;

        const NOW: i64 = 2_000_000_000;

        fn instance(
            launcher: ExternalLauncher,
            root: &str,
            id: &str,
            version: &str,
            client: bool,
        ) -> ExternalInstance {
            ExternalInstance {
                launcher,
                id: id.to_string(),
                name: id.to_string(),
                game_dir: PathBuf::from(format!("{root}/{id}")),
                mc_version: version.to_string(),
                loader: if client {
                    GameLoader::Vanilla
                } else {
                    GameLoader::Fabric
                },
                loader_version: None,
                icon: None,
                notes: None,
                groups: Vec::new(),
                played_secs: 0,
                settings: Default::default(),
                linked_pack: None,
                unsupported_loader: None,
                skipped_parts: Vec::new(),
                layout: Default::default(),
                hints: oneclient_core::ImportHints {
                    client_profile: client,
                    last_played: Some(NOW - 86_400),
                    ..Default::default()
                },
            }
        }

        fn detection(launcher: ExternalLauncher, root: &str, ids: &[&str]) -> ExternalDetection {
            let client = launcher == ExternalLauncher::Lunar;
            ExternalDetection {
                launcher,
                root: PathBuf::from(root),
                instances: ids
                    .iter()
                    .map(|id| instance(launcher, root, id, "1.21.11", client))
                    .collect(),
                problem: None,
            }
        }

        fn items() -> Vec<ClusterBundles> {
            let mut c = cluster(2);
            c.mc_version = "1.21.11".into();
            vec![ClusterBundles {
                cluster: c,
                archives: Vec::new(),
            }]
        }

        #[test]
        fn two_installs_of_one_launcher_are_counted_apart() {
            let a = detection(ExternalLauncher::Prism, "C:/Games/PrismLauncher", &["solo"]);
            let b = detection(
                ExternalLauncher::Prism,
                "D:/PrismLauncher-2",
                &["one", "two"],
            );
            let detections = vec![a.clone(), b.clone()];
            let items = items();
            let mut plan = ImportPlan::default();
            let aid = plan.open_source(&a, &items, NOW);
            plan.choose_first(Some(aid.clone()));
            plan.source_mut(&aid).unwrap().done = true;
            let bid = plan.open_source(&b, &items, NOW);
            plan.source_mut(&bid).unwrap().done = true;
            let planned = planned_imports(&plan, &detections, &items, &|_| None);
            let rows = import_rows(&planned, &plan);
            assert_eq!(
                rows,
                vec![
                    ("solo".to_string(), "into OneClient 1.21.11".to_string()),
                    (
                        "From Prism Launcher (PrismLauncher-2)".to_string(),
                        "2 new instances".to_string()
                    ),
                    (
                        "2 instances".into(),
                        "OneClient features requested · availability unconfirmed".into()
                    ),
                ]
            );
        }

        #[test]
        fn mods_a_oneclient_version_replaces_are_said_to_stay_behind() {
            let mut l = detection(ExternalLauncher::Lunar, "C:/lunar", &["lunar-12111"]);
            l.instances[0].hints.mods = 49;
            let detections = vec![l.clone()];
            let items = items();
            let mut plan = ImportPlan::default();
            let id = plan.open_source(&l, &items, NOW);
            plan.choose_first(Some(id.clone()));
            plan.source_mut(&id).unwrap().done = true;
            let planned = planned_imports(&plan, &detections, &items, &|_| None);
            assert_eq!(
                import_rows(&planned, &plan),
                vec![
                    (
                        "lunar-12111".to_string(),
                        "into OneClient 1.21.11".to_string()
                    ),
                    (
                        "Left behind from Lunar Client".to_string(),
                        "49 mods (OneClient versions use their own)".to_string()
                    ),
                ]
            );
        }

        #[test]
        fn each_sources_rows_stay_together_and_name_where_they_come_from() {
            let l = detection(ExternalLauncher::Lunar, "C:/lunar", &["lunar-12111"]);
            let mut l = l;
            let mut pack = instance(
                ExternalLauncher::Lunar,
                "C:/lunar",
                "hoplite",
                "1.21.11",
                false,
            );
            pack.hints.last_played = Some(NOW - 2 * 86_400);
            l.instances.push(pack);
            let p = detection(ExternalLauncher::Prism, "C:/prism", &["fo"]);
            let detections = vec![l.clone(), p.clone()];
            let items = items();
            let mut plan = ImportPlan::default();
            let lid = plan.open_source(&l, &items, NOW);
            plan.choose_first(Some(lid.clone()));
            plan.source_mut(&lid).unwrap().done = true;
            let pid = plan.open_source(&p, &items, NOW);
            plan.source_mut(&pid).unwrap().done = true;
            plan.source_mut(&pid)
                .unwrap()
                .parts
                .remove(oneclient_core::Part::Screenshots);
            let planned = planned_imports(&plan, &detections, &items, &|_| None);
            let rows: Vec<String> = import_rows(&planned, &plan)
                .into_iter()
                .map(|(name, value)| format!("{name} → {value}"))
                .collect();
            assert_eq!(
                rows,
                vec![
                    "lunar-12111 → into OneClient 1.21.11",
                    "From Lunar Client → 1 new instance",
                    "hoplite → OneClient features requested · availability unconfirmed",
                    "From Prism Launcher → 1 new instance",
                    "fo → OneClient features requested · availability unconfirmed",
                    "Left behind from Prism Launcher → Screenshots",
                ]
            );
        }
    }

    mod features {
        use super::super::import_rows;
        use crate::hooks::ClusterBundles;
        use crate::view::onboarding::import::plan::ImportPlan;
        use crate::view::onboarding::planned_imports;
        use oneclient_common::domain::GameLoader;
        use oneclient_core::clusters::features::FeatureSupport;
        use oneclient_core::{ExternalDetection, ExternalInstance, ExternalLauncher};
        use std::path::PathBuf;

        fn instance(id: &str, loader: GameLoader) -> ExternalInstance {
            ExternalInstance {
                launcher: ExternalLauncher::Prism,
                id: id.to_string(),
                name: id.to_string(),
                game_dir: PathBuf::from(format!("C:/prism/{id}")),
                mc_version: "1.21.4".to_string(),
                loader,
                loader_version: None,
                icon: None,
                notes: None,
                groups: Vec::new(),
                played_secs: 0,
                settings: Default::default(),
                linked_pack: None,
                unsupported_loader: None,
                skipped_parts: Vec::new(),
                layout: Default::default(),
                hints: oneclient_core::ImportHints {
                    last_played: Some(1_999_000_000),
                    ..Default::default()
                },
            }
        }

        /// Features asked for on every instance; `support` per loader
        fn rows(support: &dyn Fn(&ExternalInstance) -> Option<FeatureSupport>) -> Vec<String> {
            let p = ExternalDetection {
                launcher: ExternalLauncher::Prism,
                root: PathBuf::from("C:/prism"),
                instances: vec![
                    instance("fabric", GameLoader::Fabric),
                    instance("quilt", GameLoader::Quilt),
                    instance("vanilla", GameLoader::Vanilla),
                ],
                problem: None,
            };
            let items: Vec<ClusterBundles> = Vec::new();
            let mut plan = ImportPlan::default();
            let id = plan.open_source(&p, &items, 2_000_000_000);
            plan.choose_first(Some(id.clone()));
            let keys: Vec<String> = plan.source(&id).unwrap().picks.keys().cloned().collect();
            for key in &keys {
                plan.set_selected(&id, key, true);
                plan.set_features(&id, key, true);
            }
            plan.source_mut(&id).unwrap().done = true;
            let detections = vec![p];
            let planned = planned_imports(&plan, &detections, &items, support);
            import_rows(&planned, &plan)
                .into_iter()
                .map(|(name, value)| format!("{name} → {value}"))
                .collect()
        }

        #[test]
        fn features_not_yet_confirmed_are_said_apart() {
            // Fabric confirmed, the others not checked yet
            let one_known = rows(&|i: &ExternalInstance| {
                (i.loader == GameLoader::Fabric).then_some(FeatureSupport::Supported)
            });
            assert_eq!(
                one_known,
                vec![
                    "From Prism Launcher → 3 new instances · 1 with OneClient features",
                    "2 instances → OneClient features requested · availability unconfirmed",
                ]
            );
            // One unconfirmed: named
            let two_known = rows(&|i: &ExternalInstance| match i.loader {
                GameLoader::Vanilla => Some(FeatureSupport::Unknown),
                GameLoader::Quilt => Some(FeatureSupport::SupportedWithLoaderSwitch(
                    GameLoader::Fabric,
                )),
                _ => Some(FeatureSupport::Supported),
            });
            assert_eq!(
                two_known,
                vec![
                    "From Prism Launcher → 3 new instances · 2 with OneClient features",
                    "vanilla → OneClient features requested · availability unconfirmed",
                ]
            );
        }
    }

    #[test]
    fn every_version_is_recorded_once() {
        let mut second = cluster(2);
        second.mc_version = "1.20.1".to_string();
        let items = vec![
            ClusterBundles {
                cluster: cluster(1),
                archives: Vec::new(),
            },
            ClusterBundles {
                cluster: second,
                archives: Vec::new(),
            },
            ClusterBundles {
                cluster: cluster(3),
                archives: Vec::new(),
            },
        ];

        assert_eq!(seen_versions(&items), vec!["1.20.1", "1.21.11"]);
    }
}
