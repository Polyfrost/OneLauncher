use freya::prelude::*;
use freya::query::{Query, QueryCapability, use_query};
use oneclient_core::{ExternalInstance, ImportBadModCheck, LauncherError};

use super::bring::warning_line;
use crate::i18n::{t, tf};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Check;

impl QueryCapability for Check {
    type Ok = ImportBadModCheck;
    type Err = LauncherError;
    type Keys = Vec<ExternalInstance>;

    async fn run(&self, instances: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let instances = instances.clone();
        Ok(crate::launcher::off_ui(async move {
            let mut result = ImportBadModCheck {
                names: Vec::new(),
                complete: true,
            };
            for instance in instances {
                let check = oneclient_core::check_import_bad_mods(&state, &instance).await;
                result.names.extend(check.names);
                result.complete &= check.complete;
            }
            result.names.sort();
            result.names.dedup();
            result
        })
        .await)
    }
}

/// Level with the list's own inset on every side
const ABOVE_PARTS: Gaps = Gaps::new(0., 0., 6., 0.);

#[derive(PartialEq)]
pub(super) struct ModWarning(pub Vec<ExternalInstance>);

impl Component for ModWarning {
    fn render(&self) -> impl IntoElement {
        let query = use_query(Query::new(self.0.clone(), Check));
        let reader = query.read();
        let state = reader.state();
        if let Some(check) = state.ok() {
            return notice(check)
                .map(|text| warning_line(text, ABOVE_PARTS))
                .unwrap_or_else(|| rect().into_element());
        }
        if crate::hooks::query_error(&query).is_some() {
            return warning_line(
                t("oneclient.onboarding.import.mods.incomplete").to_string(),
                ABOVE_PARTS,
            );
        }
        label()
            .text(t("oneclient.onboarding.import.mods.checking"))
            .font_size(crate::theme::text_size(12.))
            .color(crate::theme::colors::fg_secondary_readable())
            .margin(Gaps::new(6., 10., 6., 10.))
            .into_element()
    }
}

fn notice(check: &ImportBadModCheck) -> Option<String> {
    let mut lines = Vec::new();
    if !check.names.is_empty() {
        lines.push(tf(
            if check.names.len() == 1 {
                "oneclient.onboarding.import.mods.flagged_one"
            } else {
                "oneclient.onboarding.import.mods.flagged"
            },
            &[&check.names.join(", ")],
        ));
    }
    if !check.complete {
        lines.push(t("oneclient.onboarding.import.mods.incomplete").to_string());
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_checks_keep_confirmed_names_and_never_claim_a_clean_result() {
        let mut check = ImportBadModCheck::default();
        assert!(notice(&check).is_some());
        check.names.push("ExampleMod".into());
        assert!(notice(&check).unwrap().contains("ExampleMod"));
        check.complete = true;
        assert!(notice(&check).unwrap().contains("ExampleMod"));
        check.names.clear();
        assert_eq!(notice(&check), None);
    }
}
