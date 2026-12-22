use freya::query::{Query, QueryCapability, UseQuery, use_query};
use oneclient_cluster::profiles::get_profile_or_default;
use oneclient_core::settings::GameSettingsProfile;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GameProfileQuery;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GameProfileKeys {
    pub name: Option<String>,
}

impl QueryCapability for GameProfileQuery {
    type Ok = GameSettingsProfile;
    type Err = String;
    type Keys = GameProfileKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let name = keys.name.clone();
        let state = crate::launcher::state().map_err(|e| e.to_string())?;
        let global = state.settings.read().global_game_settings.clone();
        get_profile_or_default(&state.services.db, &global, name.as_deref())
            .await
            .map_err(|e| e.to_string())
    }
}

pub fn use_game_profile(name: Option<impl Into<String>>) -> UseQuery<GameProfileQuery> {
    use_query(Query::new(
        GameProfileKeys {
            name: name.map(Into::into),
        },
        GameProfileQuery,
    ))
}

pub fn try_game_profile(query: &UseQuery<GameProfileQuery>) -> Option<GameSettingsProfile> {
    super::state::settled_or_loading(query)
}
