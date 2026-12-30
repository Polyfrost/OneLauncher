// TODO Remove this once freya has some workaround for this
#![allow(float_literal_f32_fallback)]
// Instrumented oneclient_core async call chains exceed the default limit
#![recursion_limit = "256"]

mod account_prompt;
mod assets;
pub mod chat;
mod components;
pub mod crash_report;
pub mod disable;
pub mod essential;
pub mod invite_join;
pub mod events;
pub mod hooks;
pub(crate) mod i18n;
mod install;
mod keyboard_shortcuts;
mod launcher;
mod layout;
pub mod loader_update;
pub mod microsoft_java;
mod motion;
mod notifications;
pub mod platform;
pub mod recovery;
mod routes;
pub mod state;
pub mod theme;
mod transfer;
pub mod translations;
mod ui;
pub mod updater;
pub(crate) mod utils;
mod view;

pub mod constants;

pub use assets::AppAssets;
pub use components::{ConfirmLinkOverlay, DisableDependentsOverlay, EssentialConfirmOverlay};
pub use events::EventPump;
pub use hooks::*;
pub use routes::{Route, router};
pub use state::{AppChannel, AppState};
pub use view::chat::close_chat_window;

#[cfg(test)]
mod throwaway_browse {
    use crate::state::LauncherInit;
    use crate::*;
    use freya::prelude::*;
    use freya::router::*;
    use freya_testing::prelude::*;
    use std::time::Duration;

    fn app() -> impl IntoElement {
        let station = use_provide_station(|| AppState {
            launcher: LauncherInit { ready: true, ..LauncherInit::default() },
            settings: {
                let mut s = crate::state::SettingsState::default();
                if std::env::var_os("LIST").is_some() {
                    s.settings.set_view_state("browser.mod", oneclient_core::settings::ViewState {
                        layout: oneclient_core::settings::ViewLayout::List,
                        ..Default::default()
                    });
                }
                s
            },
            ..AppState::default()
        });
        let actions = use_hook(move || {
            let (signals_tx, signals_rx) = tokio::sync::mpsc::unbounded_channel();
            let (bus, events_rx) = oneclient_events::EventBus::channel();
            std::mem::forget((signals_rx, events_rx));
            Actions::new(station, signals_tx, bus)
        });
        use_provide_actions(&actions);
        let a = use_state(|| None::<String>);
        use_provide_link_confirm(LinkConfirmState(a));
        let b = use_state(|| None);
        use_provide_disable_confirm(DisableConfirmState(b));
        let c = use_state(|| None);
        use_provide_essential_guard(EssentialGuardState(c));
        use_provide_start_maximized(StartMaximizedState(false));
        rect().expanded().font_family(theme::font()).font_size(theme::text_size(16.)).child(
            Router::<Route>::new(|| RouterConfig::default().with_initial_path(Route::Browser {
                cluster_id: 1, package_type: "mod".into(), pick_cluster: true,
            })),
        )
    }

    #[test]
    fn shots() {
        let out = std::path::PathBuf::from(std::env::var("SHOTS").unwrap());
        oneclient_common::paths::set_data_dir(out.join("data"));
        std::fs::create_dir_all(out.join("data")).unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(8 << 20).build().unwrap();
        let _g = rt.enter();
        let (bus, _rx) = oneclient_events::EventBus::channel();
        launcher::install(rt.block_on(oneclient_core::LauncherState::new(bus)).unwrap());
        let (mut t, _) = TestingRunner::new(app, (1280., 800.).into(), |_| (), 1.);
        let fonts: Vec<(&str, Vec<u8>)> = theme::load_fonts().into_iter()
            .map(|(n, b)| (&*Box::leak(n.to_string().into_boxed_str()), b.to_vec())).collect();
        t.set_fonts(fonts.iter().map(|(n, b)| (*n, b.as_slice())).collect());
        t.poll(Duration::from_millis(50), Duration::from_secs(12));
        t.render_to_file(out.join("start.png"));
        let input = t.find(|n, e| (e.accessibility().builder.role() == AccessibilityRole::SearchInput
            || e.accessibility().builder.role() == AccessibilityRole::TextInput).then(|| n.layout().area)).unwrap();
        t.click_cursor((input.center().x as f64, input.center().y as f64));
        let press_two = |t: &mut TestingRunner| {
            let area = t.find(|n, e| Label::try_downcast(e).filter(|l| l.text.as_ref() == "2").map(|_| n.layout().area)).unwrap();
            t.click_cursor((area.center().x as f64, area.center().y as f64));
        };
        let click_input = |t: &mut TestingRunner| t.click_cursor((input.center().x as f64, input.center().y as f64));
        let run = |t: &mut TestingRunner, name: &str| {
            for i in 0..36 {
                t.poll(Duration::from_millis(25), Duration::from_millis(75));
                t.render_to_file(out.join(format!("{name}-{i:02}.png")));
            }
        };
        t.write_text("so");
        run(&mut t, "1-page1-text");
        press_two(&mut t);
        run(&mut t, "2-page-press");
        click_input(&mut t);
        t.write_text("d");
        run(&mut t, "3-page2-text");
        t.write_text("zqxzqxjj");
        run(&mut t, "4-to-none");
        t.write_text("k");
        run(&mut t, "5-none-to-none");
        for _ in 0..12 { t.press_key(Key::Named(NamedKey::Backspace)); }
        t.write_text("map");
        run(&mut t, "6-none-to-some");
        t.press_key(Key::Named(NamedKey::Backspace));
        t.write_text("P");
        run(&mut t, "7-case-only");
    }
}
