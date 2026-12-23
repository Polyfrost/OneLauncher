use std::path::PathBuf;

use freya::query::{Query, QueryCapability, UseQuery, use_query};
use oneclient_common::domain::GameLoader;
use oneclient_core::{
    ExternalInstance, LauncherError, ScreenedInstance, screen_external_instances,
    screen_modpack_file,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImportScreeningQuery {
    instances: Vec<ExternalInstance>,
    modpack: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImportScreeningKeys {
    instances: Vec<(PathBuf, String)>,
    modpack: Option<PathBuf>,
}

impl QueryCapability for ImportScreeningQuery {
    type Ok = Vec<ScreenedInstance>;
    type Err = LauncherError;
    type Keys = ImportScreeningKeys;

    async fn run(&self, _keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        if let Some(path) = self.modpack.clone() {
            let state = crate::launcher::state()?;
            return crate::launcher::off_ui(async move {
                let (screened, prepared) = screen_modpack_file(&state, &path).await?;
                crate::hooks::actions::remember_reviewed_pack(prepared);
                Ok(vec![screened])
            })
            .await;
        }
        if self.instances.is_empty() {
            return Ok(Vec::new());
        }
        let state = crate::launcher::state()?;
        let instances = self.instances.clone();
        crate::launcher::off_ui(async move { screen_external_instances(&state, &instances).await })
            .await
    }
}

fn keys_for(instances: &[ExternalInstance], modpack: Option<&PathBuf>) -> ImportScreeningKeys {
    ImportScreeningKeys {
        instances: instances
            .iter()
            .map(|i| (i.game_dir.clone(), i.id.clone()))
            .collect(),
        modpack: modpack.cloned(),
    }
}

pub fn use_import_screening(
    instances: Vec<ExternalInstance>,
    modpack: Option<PathBuf>,
) -> UseQuery<ImportScreeningQuery> {
    use_query(Query::new(
        keys_for(&instances, modpack.as_ref()),
        ImportScreeningQuery { instances, modpack },
    ))
}

pub fn import_screening(query: &UseQuery<ImportScreeningQuery>) -> Option<Vec<ScreenedInstance>> {
    super::state::settled_or_loading(query)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModpackHeaderQuery;

impl QueryCapability for ModpackHeaderQuery {
    type Ok = Option<(String, GameLoader)>;
    type Err = LauncherError;
    type Keys = Option<PathBuf>;

    async fn run(&self, path: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let Some(path) = path.clone() else {
            return Ok(None);
        };
        crate::launcher::off_ui(async move {
            Ok(Some(oneclient_content::modpacks::read_modpack_header(&path).await?))
        })
        .await
    }
}

pub fn use_modpack_header(path: Option<PathBuf>) -> Option<Option<(String, GameLoader)>> {
    let query = use_query(Query::new(path, ModpackHeaderQuery));
    super::state::settled_or_loading(&query)
        .or_else(|| super::state::query_error(&query).map(|_| None))
}
