use std::collections::HashMap;

use freya::query::{Query, QueryCapability, UseQuery, use_query};
use oneclient_common::domain::GameLoader;
use oneclient_core::clusters::features::{FeatureSupport, support_for};
use oneclient_core::{
    ExternalInstance, ImportSurvey, LauncherError, survey_import_counts, survey_import_sizes,
};

/// What the picked instances of one source hold, part by part
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImportSurveyQuery {
    instances: Vec<ExternalInstance>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImportSurveyKeys {
    instances: Vec<(std::path::PathBuf, String)>,
    sizes: bool,
}

impl QueryCapability for ImportSurveyQuery {
    type Ok = ImportSurvey;
    type Err = LauncherError;
    type Keys = ImportSurveyKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let instances = self.instances.clone();
        let sizes = keys.sizes;
        Ok(crate::launcher::off_ui(async move {
            if sizes {
                // Kept per set of instances, so going Back and Next again
                // does not walk the folders twice
                survey_import_sizes(&instances, Default::default()).await
            } else {
                survey_import_counts(&instances).await
            }
        })
        .await)
    }
}

/// Counts when `sizes` is false (a few folder listings), sizes otherwise
pub fn use_import_survey(
    instances: Vec<ExternalInstance>,
    sizes: bool,
) -> UseQuery<ImportSurveyQuery> {
    let mut sorted = instances;
    sorted.sort_by(|a, b| a.game_dir.cmp(&b.game_dir).then(a.id.cmp(&b.id)));
    use_query(Query::new(
        ImportSurveyKeys {
            instances: sorted
                .iter()
                .map(|i| (i.game_dir.clone(), i.id.clone()))
                .collect(),
            sizes,
        },
        ImportSurveyQuery { instances: sorted },
    ))
}

pub fn import_survey(query: &UseQuery<ImportSurveyQuery>) -> Option<ImportSurvey> {
    super::state::settled_or_loading(query)
}

/// Whether OneClient's features can go on top of instances that don't
/// exist yet: `(version, loader, has mods)` each
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FeatureSupportQuery;

/// The versions asked about, and the bundle catalog revision they were
/// asked against: a catalog sync asks again
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FeatureSupportKeys(pub Vec<(String, GameLoader, bool)>, pub u64);

impl QueryCapability for FeatureSupportQuery {
    type Ok = HashMap<(String, GameLoader, bool), FeatureSupport>;
    type Err = LauncherError;
    type Keys = FeatureSupportKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let wanted = keys.0.clone();
        Ok(crate::launcher::off_ui(async move {
            let mut found = HashMap::new();
            for (version, loader, mods) in wanted {
                let support = support_for(&state, &version, loader, mods).await;
                found.insert((version, loader, mods), support);
            }
            found
        })
        .await)
    }
}

/// Keyed on `revision`, the catalog revision the screen observed, the same
/// one an instance's Settings key their check on, so both refresh together
pub fn use_import_feature_support(
    instances: &[ExternalInstance],
    revision: u64,
) -> UseQuery<FeatureSupportQuery> {
    let mut wanted: Vec<(String, GameLoader, bool)> = instances
        .iter()
        .map(|i| (i.mc_version.clone(), i.loader, i.hints.mods > 0))
        .collect();
    wanted.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)));
    wanted.dedup();
    use_query(Query::new(
        FeatureSupportKeys(wanted, revision),
        FeatureSupportQuery,
    ))
}

/// Each instance's support, once known
pub fn feature_support(
    query: &UseQuery<FeatureSupportQuery>,
    instance: &ExternalInstance,
) -> Option<FeatureSupport> {
    query
        .read()
        .state()
        .ok()?
        .get(&(
            instance.mc_version.clone(),
            instance.loader,
            instance.hints.mods > 0,
        ))
        .cloned()
}
