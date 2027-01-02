use super::super::install_target::{BrowseInstallPicker, InstallRequest};
use super::*;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use freya::engine::prelude::{Paint, SamplingOptions, SkData, SkImage, SkRect};
use freya::router::RouterContext;
use oneclient_content::packages::types::ProjectSummary;
use oneclient_content::packages::{ContentType, ProviderId};
use oneclient_core::clusters::ModpackSource;
use skia_safe::sampling_options::CubicResampler;
use skia_safe::{BlendMode, Color4f, Matrix, TileMode, gradient, shaders};

use crate::components::{Button, Icon, IconType};
use crate::hooks::{
    ClusterAction, SearchOverride, content_type_for_slug, loaded_image, query_is_loading,
    settled_or_loading, use_cached_image, use_cluster, use_dispatch, use_installs_snapshot,
    use_package_versions_when,
};
use crate::i18n::{t, tf};
use crate::routes::Route;
use crate::theme::{colors, rounded, rounded_px, text_size};
use crate::ui::border_all_color;
use crate::view::app::browser::{cluster_version, use_version_filter};

type InstalledMap = HashMap<(ProviderId, String), Installed>;

/// Height of the install control, matched by the installed pill that replaces it
const INSTALL_BUTTON_H: f32 = 28.;
/// How far the icon's color reaches down the card, and how strong it is
const WASH_H: f32 = 96.;
/// How much of the icon's colors the card's own fill covers at the top, out of 255
const WASH_COVER: u8 = 194;
/// Small enough that scaling the icon back up leaves only its colors
const WASH_EDGE: u32 = 6;

/// Hover lifts the rim and fill a step so a card reads as pressable without an animation
fn card_surface(rect: Rect, focused: bool, hovered: bool) -> Rect {
    if colors::active_theme().liquid_glass {
        return crate::theme::glass::content(rect, colors::page_elevated(), 16.).maybe(
            focused || hovered,
            |el| {
                el.border(border_all_color(
                    1.,
                    if focused {
                        colors::brand()
                    } else {
                        colors::component_border_hover()
                    },
                ))
            },
        );
    }
    rect.corner_radius(rounded(8.))
        .background(if hovered {
            colors::component_bg_hover()
        } else {
            colors::component_bg()
        })
        .border(border_all_color(
            1.,
            if focused {
                colors::brand()
            } else if hovered {
                colors::component_border_hover()
            } else if colors::is_light() {
                // The usual rim all but disappears between the pale card and the pale page
                colors::component_border_hover()
            } else {
                colors::component_border()
            },
        ))
}

#[derive(Clone, PartialEq)]
struct CardInstalled {
    source: InstallSource,
    enable: Option<ClusterAction>,
}

fn installed_for(
    installed: &InstalledMap,
    item: &ProjectSummary,
    cluster_id: i64,
) -> Option<CardInstalled> {
    installed
        .get(&(item.provider, item.id.clone()))
        .map(|installed| card_installed(installed, cluster_id))
}

/// A bundled mod that hasn't been downloaded yet still reads as bundled: the bundle fetches it on
/// the next launch, so offering Install would only add a second copy
fn card_installed(installed: &Installed, cluster_id: i64) -> CardInstalled {
    CardInstalled {
        source: installed.source,
        enable: installed
            .disabled_bundled()
            .and_then(|version| version.enable_action(cluster_id)),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn grid_row(
    row: Vec<ProjectSummary>,
    cluster_id: i64,
    package_type: &str,
    installed: &InstalledMap,
    ownership_ready: bool,
    cols: usize,
    add_to_cluster: bool,
    search_override: Option<SearchOverride>,
) -> impl IntoElement {
    let package_type = package_type.to_string();
    let fill = cols.saturating_sub(row.len());
    let installed: Vec<Option<CardInstalled>> = row
        .iter()
        .map(|item| installed_for(installed, item, cluster_id))
        .collect();

    rect()
        .horizontal()
        .width(Size::fill())
        .height(Size::px(CARD_H))
        .spacing(GRID_SPACING)
        .content(Content::Flex)
        .children(
            row.into_iter()
                .zip(installed)
                .map(move |(item, installed)| {
                    let key = (item.provider, item.id.clone());
                    PackageCard::new(
                        item,
                        cluster_id,
                        package_type.clone(),
                        installed,
                        ownership_ready,
                        add_to_cluster,
                        search_override.clone(),
                    )
                    .key(key)
                    .into_element()
                }),
        )
        .maybe(fill > 0, move |mut el| {
            for _ in 0..fill {
                el = el.child(rect().width(Size::flex(1.0)));
            }
            el
        })
        .into_element()
}

fn open_package(
    cluster_id: i64,
    package_type: &str,
    provider: ProviderId,
    id: &str,
    add_to_cluster: bool,
) {
    let router = RouterContext::get();
    let in_instance = matches!(
        router.current::<Route>(),
        Route::Browser {
            in_instance: true,
            ..
        }
    );
    let _ = router.push(Route::BrowserPackage {
        cluster_id,
        package_type: package_type.to_string(),
        package_id: encode_package_id(provider, id),
        add_to_cluster,
        in_instance,
    });
}

#[derive(PartialEq)]
struct PackageCard {
    item: ProjectSummary,
    cluster_id: i64,
    package_type: String,
    installed: Option<CardInstalled>,
    ownership_ready: bool,
    add_to_cluster: bool,
    search_override: Option<SearchOverride>,
    key: DiffKey,
}

impl PackageCard {
    fn new(
        item: ProjectSummary,
        cluster_id: i64,
        package_type: String,
        installed: Option<CardInstalled>,
        ownership_ready: bool,
        add_to_cluster: bool,
        search_override: Option<SearchOverride>,
    ) -> Self {
        Self {
            item,
            cluster_id,
            package_type,
            installed,
            ownership_ready,
            add_to_cluster,
            search_override,
            key: DiffKey::None,
        }
    }
}

impl KeyExt for PackageCard {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for PackageCard {
    fn render(&self) -> impl IntoElement {
        let id = self.item.id.clone();
        let provider = self.item.provider;
        let package_type = self.package_type.clone();
        let icon_url = self.item.icon_url.clone();
        let cluster_id = self.cluster_id;
        let add_to_cluster = self.add_to_cluster;

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let focused = crate::layout::own_keyboard_ring(focus());
        let mut hovering = use_state(|| false);
        let hovered = *hovering.read();

        let header = rect()
            .horizontal()
            .width(Size::fill())
            .cross_align(Alignment::Center)
            .content(Content::Flex)
            .spacing(12.)
            .child(Thumbnail::new(icon_url.clone(), CARD_ICON).radius(10.))
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.0))
                    .spacing(3.)
                    .child(
                        label()
                            .text(self.item.name.clone())
                            .font_size(text_size(15.))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .width(Size::fill())
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .color(colors::fg_primary()),
                    )
                    .child(
                        rect()
                            .horizontal()
                            .width(Size::fill())
                            .content(Content::Flex)
                            .cross_align(Alignment::Center)
                            .spacing(5.)
                            .child(Icon::new(self.item.provider).size(11.))
                            .child(
                                label()
                                    .text(self.item.author.clone())
                                    .font_size(text_size(12.))
                                    .width(Size::flex(1.0))
                                    .max_lines(1)
                                    .text_overflow(TextOverflow::Ellipsis)
                                    .color(colors::fg_secondary()),
                            ),
                    ),
            );

        card_surface(rect(), focused, hovered)
            .vertical()
            .width(Size::flex(1.0))
            .height(Size::px(CARD_H))
            .overflow(Overflow::Clip)
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_press(move |_| {
                open_package(cluster_id, &package_type, provider, &id, add_to_cluster)
            })
            // No installed badge, the control at the foot of the card already states it
            .child(IconWash {
                icon_url,
                surface: if hovered {
                    colors::component_bg_hover()
                } else {
                    colors::component_bg()
                },
            })
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .height(Size::fill())
                    .layer(Layer::Relative(4))
                    .padding(Gaps::new_all(CARD_PAD))
                    .spacing(10.)
                    .content(Content::Flex)
                    .child(header)
                    .child(
                        // Takes what the footer leaves and clips, so a tall font or a narrow
                        // card can never run the summary into the button
                        rect()
                            .width(Size::fill())
                            .height(Size::flex(1.0))
                            .overflow(Overflow::Clip)
                            .child(
                                label()
                                    .text(self.item.summary.clone())
                                    .font_size(text_size(12.))
                                    .line_height(1.35)
                                    .max_lines(2)
                                    .text_overflow(TextOverflow::Ellipsis)
                                    .width(Size::fill())
                                    .color(colors::fg_primary().with_a(190)),
                            ),
                    )
                    .child(
                        rect()
                            .horizontal()
                            .width(Size::fill())
                            .height(Size::px(INSTALL_BUTTON_H))
                            .main_align(Alignment::SpaceBetween)
                            .cross_align(Alignment::Center)
                            .child(downloads_row(self.item.downloads))
                            .child(InstallButton::new(
                                &self.item,
                                self.cluster_id,
                                &self.package_type,
                                self.installed.clone(),
                                self.ownership_ready,
                                self.add_to_cluster,
                                self.search_override.clone(),
                            )),
                    ),
            )
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}

/// The project's own colors behind the top of its card, taken from its icon and faded into the
/// card. Projects without an icon keep a plain card.
#[derive(PartialEq)]
struct IconWash {
    icon_url: Option<String>,
    /// The card's fill, which the colors fade into
    surface: Color,
}

impl Component for IconWash {
    fn render(&self) -> impl IntoElement {
        // Glass cards already take color from what's behind them
        let icon_url = self
            .icon_url
            .clone()
            .filter(|_| !colors::active_theme().liquid_glass);
        let query = use_cached_image(icon_url.clone(), WASH_EDGE);
        let loaded = loaded_image(icon_url.as_deref(), &query);
        let decoded = use_hook(|| Rc::new(RefCell::new(None::<(String, SkImage)>)));
        let image = loaded.and_then(|(key, bytes)| {
            let mut decoded = decoded.borrow_mut();
            if decoded.as_ref().is_none_or(|(held, _)| *held != key) {
                *decoded =
                    SkImage::from_encoded(SkData::new_copy(&bytes)).map(|image| (key, image));
            }
            decoded.as_ref().map(|(_, image)| image.clone())
        });
        let layer = || {
            rect()
                .position(Position::new_absolute().top(0.).left(0.))
                .width(Size::fill())
                .height(Size::px(WASH_H))
                .interactive(false)
        };
        let surface = self.surface;
        layer().maybe_child(image.map(|image| {
            // Inside the card's border, so the outline stays whole
            layer()
                .margin(Gaps::new(1., 1., 0., 1.))
                .corner_radius(CornerRadius::new_symmetric(rounded_px(7.), 0.))
                .background(RenderCallback::new(move |ctx: &mut FillRenderContext| {
                    let RenderTarget::Background { canvas, .. } = &ctx.target else {
                        return;
                    };
                    let (w, h) = (ctx.size.width, ctx.size.height);
                    if let Some(paint) = wash_paint(&image, surface, w, h) {
                        canvas.draw_rect(SkRect::from_wh(w, h), &paint);
                    }
                }))
        }))
    }
}

/// The icon scaled to cover the wash and its fade in one fill. As two shapes their edges fall
/// between pixels at 125% scaling, and a line of the bare icon shows where the fade ends.
fn wash_paint(image: &SkImage, surface: Color, w: f32, h: f32) -> Option<Paint> {
    let (iw, ih) = (image.width() as f32, image.height() as f32);
    let scale = (w / iw).max(h / ih);
    // From the icon's top edge, whose color is plainer than the logo in its middle
    let cover = Matrix::scale((scale, scale));
    let icon = image.to_shader(
        (TileMode::Clamp, TileMode::Clamp),
        SamplingOptions::from(CubicResampler::mitchell()),
        &cover,
    )?;
    let stops = [
        Color4f::from(surface.with_a(WASH_COVER)),
        Color4f::from(surface),
    ];
    let ramp = gradient::Gradient::new(
        gradient::Colors::new(&stops, None, TileMode::Clamp, None),
        gradient::Interpolation::default(),
    );
    let fade = gradient::shaders::linear_gradient(((0., 0.), (0., h)), &ramp, None)?;
    let mut paint = Paint::default();
    paint.set_shader(shaders::blend(BlendMode::SrcOver, icon, fade));
    Some(paint)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn list_row(
    item: ProjectSummary,
    cluster_id: i64,
    package_type: &str,
    installed: &InstalledMap,
    ownership_ready: bool,
    add_to_cluster: bool,
    search_override: Option<SearchOverride>,
    compact: bool,
) -> impl IntoElement {
    let key = (item.provider, item.id.clone());
    ListRow {
        installed: installed_for(installed, &item, cluster_id),
        ownership_ready,
        item,
        cluster_id,
        package_type: package_type.to_string(),
        add_to_cluster,
        search_override,
        compact,
        key: DiffKey::None,
    }
    .key(key)
}

#[derive(PartialEq)]
struct ListRow {
    item: ProjectSummary,
    cluster_id: i64,
    package_type: String,
    installed: Option<CardInstalled>,
    ownership_ready: bool,
    add_to_cluster: bool,
    search_override: Option<SearchOverride>,
    /// Too narrow for the author beside the name and a downloads column of its own
    compact: bool,
    key: DiffKey,
}

impl KeyExt for ListRow {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for ListRow {
    fn render(&self) -> impl IntoElement {
        let item = self.item.clone();
        let cluster_id = self.cluster_id;
        let id = item.id.clone();
        let provider = item.provider;
        let package_type = self.package_type.clone();
        let add_to_cluster = self.add_to_cluster;
        let compact = self.compact;

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let focused = crate::layout::own_keyboard_ring(focus());
        let mut hovering = use_state(|| false);
        let hovered = *hovering.read();

        let name = label()
            .text(item.name.clone())
            .font_size(text_size(15.))
            .font_weight(FontWeight::SEMI_BOLD)
            .max_lines(1)
            .text_overflow(TextOverflow::Ellipsis)
            .color(colors::fg_primary());
        let meta = |text: String| {
            label()
                .text(text)
                .font_size(text_size(11.))
                .max_lines(1)
                .text_overflow(TextOverflow::Ellipsis)
                .color(colors::fg_primary().with_a(140))
        };
        let summary = label()
            .text(item.summary.clone())
            .font_size(text_size(11.))
            .max_lines(if compact { 1 } else { 2 })
            .text_overflow(TextOverflow::Ellipsis)
            .width(Size::fill())
            .color(colors::fg_primary().with_a(184));

        // Clipped so nothing in here can paint over the downloads count or the install control
        let text = rect()
            .vertical()
            .width(Size::flex(1.0))
            .overflow(Overflow::Clip)
            .spacing(3.);
        let text = if compact {
            text.child(name.width(Size::fill()))
                .child(
                    rect()
                        .horizontal()
                        .width(Size::fill())
                        .content(Content::Flex)
                        .cross_align(Alignment::Center)
                        .spacing(5.)
                        .child(Icon::new(item.provider).size(11.))
                        .child(
                            meta(tf(
                                "oneclient.browser.index.card.author_downloads",
                                &[&item.author, &abbreviate_number(item.downloads)],
                            ))
                            .width(Size::flex(1.0)),
                        ),
                )
                .child(summary)
        } else {
            text.child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .cross_align(Alignment::Center)
                    .spacing(6.)
                    .child(name.max_width(Size::percent(60.)))
                    .child(meta(tf(
                        "oneclient.browser.index.card.author",
                        &[&item.author],
                    )))
                    .child(Icon::new(item.provider).size(12.)),
            )
            .child(summary)
        };

        card_surface(rect(), focused, hovered)
            .horizontal()
            .width(Size::fill())
            .height(Size::px(LIST_ROW_H))
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .cross_align(Alignment::Center)
            .spacing(12.)
            .padding(Gaps::new_symmetric(0., 14.))
            .overflow(Overflow::Clip)
            .content(Content::Flex)
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_press(move |_| {
                open_package(cluster_id, &package_type, provider, &id, add_to_cluster)
            })
            .child(Thumbnail::new(item.icon_url.clone(), 48.).radius(6.))
            .child(text)
            .maybe_child((!compact).then(|| downloads_row(item.downloads)))
            .child(InstallButton::new(
                &self.item,
                self.cluster_id,
                &self.package_type,
                self.installed.clone(),
                self.ownership_ready,
                self.add_to_cluster,
                self.search_override.clone(),
            ))
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn instance_row(
    item: ProjectSummary,
    cluster_id: i64,
    package_type: &str,
    installed: &InstalledMap,
    ownership_ready: bool,
    add_to_cluster: bool,
    search_override: Option<SearchOverride>,
    compact: bool,
) -> impl IntoElement {
    let key = (item.provider, item.id.clone());
    InstanceRow {
        installed: installed_for(installed, &item, cluster_id),
        ownership_ready,
        item,
        cluster_id,
        package_type: package_type.to_string(),
        add_to_cluster,
        search_override,
        compact,
        key: DiffKey::None,
    }
    .key(key)
}

/// A result inside the instance pop-up, on the same row surface as the instance's content pages
#[derive(PartialEq)]
struct InstanceRow {
    item: ProjectSummary,
    cluster_id: i64,
    package_type: String,
    installed: Option<CardInstalled>,
    ownership_ready: bool,
    add_to_cluster: bool,
    search_override: Option<SearchOverride>,
    /// Too narrow for the downloads count beside the install control
    compact: bool,
    key: DiffKey,
}

impl KeyExt for InstanceRow {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for InstanceRow {
    fn render(&self) -> impl IntoElement {
        let item = &self.item;
        let cluster_id = self.cluster_id;
        let id = item.id.clone();
        let provider = item.provider;
        let package_type = self.package_type.clone();
        let add_to_cluster = self.add_to_cluster;

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let hovered = use_state(|| false);
        let author = (!item.author.is_empty())
            .then(|| tf("oneclient.browser.index.card.author", &[&item.author]));
        let line = crate::components::joined_line(
            author
                .iter()
                .map(String::as_str)
                .chain([item.summary.as_str()]),
        );

        crate::components::row_surface(hovered)
            .maybe(crate::layout::own_keyboard_ring(focus()), |el| {
                el.border(border_all_color(1., colors::brand()).alignment(BorderAlignment::Inner))
            })
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .a11y_alt(item.name.clone())
            .cursor(CursorIcon::Pointer)
            .on_press(move |_| {
                open_package(cluster_id, &package_type, provider, &id, add_to_cluster)
            })
            .child(Thumbnail::new(item.icon_url.clone(), crate::components::ROW_ICON).radius(8.))
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.0))
                    .spacing(4.)
                    .child(crate::components::row_title(
                        item.name.clone(),
                        colors::fg_primary(),
                    ))
                    .maybe(!line.is_empty(), |el| {
                        el.child(crate::components::row_line(line, colors::fg_secondary()))
                    }),
            )
            .maybe_child((!self.compact).then(|| {
                rect()
                    .horizontal()
                    .cross_align(Alignment::Center)
                    .spacing(4.)
                    .child(
                        Icon::new(IconType::Download01)
                            .size(12.)
                            .color(colors::fg_secondary()),
                    )
                    .child(
                        label()
                            .text(abbreviate_number(item.downloads))
                            .font_size(text_size(12.))
                            .color(colors::fg_secondary()),
                    )
            }))
            .child(InstallButton::new(
                &self.item,
                self.cluster_id,
                &self.package_type,
                self.installed.clone(),
                self.ownership_ready,
                self.add_to_cluster,
                self.search_override.clone(),
            ))
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}

#[derive(PartialEq)]
struct InstallButton {
    provider: ProviderId,
    project_id: String,
    project_name: String,
    cluster_id: i64,
    content_type: ContentType,
    package_type: String,
    search_override: Option<SearchOverride>,
    /// Cluster already has this one, so the control becomes a static pill
    installed: Option<CardInstalled>,
    ownership_ready: bool,
    add_to_cluster: bool,
}

impl InstallButton {
    fn new(
        item: &ProjectSummary,
        cluster_id: i64,
        package_type: &str,
        installed: Option<CardInstalled>,
        ownership_ready: bool,
        add_to_cluster: bool,
        search_override: Option<SearchOverride>,
    ) -> Self {
        let content_type = content_type_for_slug(package_type);
        Self {
            provider: item.provider,
            project_id: item.id.clone(),
            project_name: item.name.clone(),
            cluster_id,
            content_type,
            package_type: package_type.to_string(),
            search_override,
            installed,
            ownership_ready,
            add_to_cluster: add_to_cluster && content_type == ContentType::Modpack,
        }
    }
}

impl Component for InstallButton {
    fn render(&self) -> impl IntoElement {
        let cluster_id = self.cluster_id;
        let provider = self.provider;
        let project_id = self.project_id.clone();

        let dispatch = use_dispatch();
        let cluster = use_cluster(cluster_id);
        let ownership_ready = self.ownership_ready;

        // The same narrowing the package page does so both agree on what "latest" installs
        let is_modpack = self.content_type == ContentType::Modpack;
        let choose_target = cluster_id == 0 && !is_modpack;
        let (game_version, loader, incompatible_mode) =
            use_version_filter(cluster_id, self.content_type, self.search_override.clone());

        let target_version = game_version.clone().filter(|_| is_modpack);
        let add_to_cluster = self.add_to_cluster;
        let (query_version, query_loader, query_limit) = versions_request(
            self.content_type,
            provider,
            game_version,
            loader,
            cluster
                .as_ref()
                .filter(|_| add_to_cluster)
                .map(|c| (c.mc_version.clone(), c.mc_loader)),
        );
        let versions_query = use_package_versions_when(
            self.installed.is_none() && !choose_target && (!add_to_cluster || cluster.is_some()),
            provider,
            project_id.clone(),
            query_version,
            query_loader,
            0,
            query_limit,
        );
        let versions_page = settled_or_loading(&versions_query);
        let loaded = versions_page.is_some();
        let versions = versions_page.map(|p| p.items).unwrap_or_default();
        let latest = if add_to_cluster {
            cluster.as_ref().and_then(|c| cluster_version(&versions, c))
        } else {
            preferred_version(&versions, self.content_type, None)
        }
        .map(|v| v.version_id.clone());
        let is_datapack = self.content_type == ContentType::DataPack;
        let mut world_prompt = use_state(|| None::<String>);
        let mut modpack_prompt = use_state(|| false);
        let mut choices = use_state(Vec::new);
        let mut install_target = use_consume::<State<Option<BrowseInstallPicker>>>();

        // Nothing to start twice while an install is running or before versions arrive
        let (installing, waiting) =
            use_installs_snapshot().package_busy(is_modpack, cluster_id, provider, &project_id);

        if ownership_ready && let Some(installed) = &self.installed {
            if let Some(action) = installed.enable.clone() {
                return EnableButton {
                    action,
                    variant: EnableVariant::Card {
                        height: INSTALL_BUTTON_H,
                    },
                }
                .into_element();
            }
            let installed = installed.source;
            let color = installed.color();
            return rect()
                .horizontal()
                .cross_align(Alignment::Center)
                .height(Size::px(INSTALL_BUTTON_H))
                .spacing(6.)
                .padding(Gaps::new_symmetric(0., 10.))
                .corner_radius(control_radius(INSTALL_BUTTON_H, 6.))
                .background(colors::component_bg())
                .border(border_all_color(1., colors::component_border()))
                .child(Icon::new(IconType::CheckCircle).size(12.).color(color))
                .child(
                    label()
                        .text(installed.label())
                        .font_size(text_size(11.))
                        .font_weight(FontWeight::NORMAL)
                        .max_lines(1)
                        .color(colors::fg_secondary()),
                )
                .into_element();
        }

        let incompatible = (add_to_cluster || is_modpack) && latest.is_none() && loaded;
        let checking = add_to_cluster && (cluster.is_none() || query_is_loading(&versions_query));

        rect()
            // The card behind is one big press target stop here so the package page doesn't open on top of the install
            .a11y_focusable(false)
            .on_press(|e: Event<PressEventData>| e.stop_propagation())
            .child(
                Button::new()
                    .primary()
                    .small()
                    .height(Size::px(INSTALL_BUTTON_H))
                    .padding(Gaps::new_symmetric(0., 11.))
                    .corner_radius(control_radius(INSTALL_BUTTON_H, 6.))
                    .enabled(
                        ownership_ready
                            && (choose_target || latest.is_some())
                            && !installing
                            && !waiting,
                    )
                    .on_press({
                        let project_id = project_id.clone();
                        let picker = BrowseInstallPicker {
                            provider,
                            content_type: self.content_type,
                            package_type: self.package_type.clone(),
                            install: InstallRequest {
                                project_id: project_id.clone(),
                                project_name: self.project_name.clone(),
                                version: None,
                                keep_installed: true,
                            },
                            on_close: (move |()| install_target.set(None)).into(),
                        };
                        move |_| {
                            if choose_target {
                                install_target.set(Some(picker.clone()));
                                return;
                            }
                            let Some(version_id) = latest.clone() else {
                                return;
                            };
                            if add_to_cluster {
                                dispatch.import_modpack(
                                    cluster_id,
                                    ModpackSource::Provider {
                                        provider,
                                        project_id: project_id.clone(),
                                        version_id,
                                    },
                                );
                            } else if is_datapack {
                                world_prompt.set(Some(version_id));
                            } else if is_modpack {
                                let picks = minecraft_choices(&versions, target_version.as_deref());
                                if picks.len() > 1 {
                                    choices.set(picks);
                                    modpack_prompt.set(true);
                                } else {
                                    let version_id = install_pick(&picks, version_id);
                                    dispatch.install_modpack(ModpackSource::Provider {
                                        provider,
                                        project_id: project_id.clone(),
                                        version_id,
                                    });
                                }
                            } else {
                                dispatch.install_package(
                                    cluster_id,
                                    provider,
                                    project_id.clone(),
                                    version_id,
                                    None,
                                    incompatible_mode,
                                );
                            }
                        }
                    })
                    .child(
                        Icon::new(if installing {
                            IconType::Loading02
                        } else {
                            IconType::Plus
                        })
                        .size(12.),
                    )
                    .child(
                        label()
                            .text(match (installing, add_to_cluster) {
                                (true, true) => t("oneclient.browser.index.card.adding"),
                                (true, false) => t("oneclient.browser.index.card.installing"),
                                (false, true) if checking => {
                                    t("oneclient.browser.index.card.checking")
                                }
                                (false, _) if incompatible => {
                                    t("oneclient.browser.index.card.incompatible")
                                }
                                (false, true) => t("oneclient.common.add"),
                                (false, false) => t("oneclient.common.install"),
                            })
                            .font_size(text_size(11.))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .max_lines(1),
                    ),
            )
            .maybe_child(world_prompt.read().is_some().then_some(WorldInstallPrompt {
                cluster_id,
                provider,
                project_id: project_id.clone(),
                pending: world_prompt,
            }))
            .maybe_child(modpack_prompt.read().then(|| ModpackVersionPrompt {
                provider,
                project_id,
                choices: choices.read().clone(),
                open: modpack_prompt,
            }))
            .into_element()
    }
}

fn downloads_row(downloads: u64) -> impl IntoElement {
    rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .spacing(4.)
        .child(
            Icon::new(IconType::Download01)
                .size(12.)
                .color(colors::fg_primary().with_a(140)),
        )
        .child(
            label()
                .text(abbreviate_number(downloads))
                .font_size(text_size(11.))
                .color(colors::fg_primary().with_a(140)),
        )
}

/// Says why every Install button is off when the instance's content can't be read, and offers Retry
pub(super) fn ownership_banner(on_retry: EventHandler<()>) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(10.)
        .padding(Gaps::new_symmetric(8., 12.))
        .corner_radius(rounded(8.))
        .background(colors::component_bg())
        .border(border_all_color(1., colors::component_border()))
        .child(
            Icon::new(IconType::AlertCircle)
                .size(16.)
                .color(colors::code_error()),
        )
        .child(
            label()
                .text(t("oneclient.browser.package.load_failed"))
                .width(Size::flex(1.0))
                .font_size(text_size(12.))
                .color(colors::fg_primary()),
        )
        .child(
            Button::new()
                .secondary()
                .small()
                .on_press(move |_| on_retry.call(()))
                .child(Icon::new(IconType::RefreshCw01).size(13.))
                .text(t("oneclient.common.retry")),
        )
        .into_element()
}
