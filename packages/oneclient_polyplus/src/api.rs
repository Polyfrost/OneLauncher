use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use bytes::Bytes;
use reqwest::{Method, Request, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;

use oneclient_auth::MinecraftAccount;
use oneclient_net::ResumableResponse;

use crate::session::{build_socket_client, login, refresh};
use crate::{PlusError, REQUEST_TIMEOUT, base_url, plus_blocked};

pub(crate) const TOKEN_LIFETIME: Duration = Duration::from_secs(100 * 60);
const TOKEN_EXPIRY: Duration = Duration::from_secs(115 * 60);
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(5);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

static CLIENT: LazyLock<Result<reqwest::Client, String>> =
    LazyLock::new(|| build_socket_client().map_err(|err| err.to_string()));

type CachedTokens = HashMap<(String, Uuid), (String, Instant)>;

static TOKENS: LazyLock<Mutex<CachedTokens>> = LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum BodySlot {
    Cape,
    Backpack,
    Glasses,
    Wings,
    LeftHand,
    RightHand,
    Hat,
    Aura,
    Boots,
    Shoulder,
    Pet,
    Tail,
    Nameplate,
    EffectA,
    EffectB,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum CosmeticType {
    Cape,
    Emote,
    Backpack,
    Glasses,
    Wings,
    Glove,
    Hat,
    Aura,
    Boots,
    Shoulder,
    Pet,
    Nameplate,
    Effect,
    #[serde(other)]
    Unknown,
}

impl CosmeticType {
    pub fn default_slot(self) -> Option<BodySlot> {
        match self {
            Self::Cape => Some(BodySlot::Cape),
            Self::Backpack => Some(BodySlot::Backpack),
            Self::Glasses => Some(BodySlot::Glasses),
            Self::Wings => Some(BodySlot::Wings),
            Self::Glove => Some(BodySlot::RightHand),
            Self::Hat => Some(BodySlot::Hat),
            Self::Aura => Some(BodySlot::Aura),
            Self::Boots => Some(BodySlot::Boots),
            Self::Shoulder => Some(BodySlot::Shoulder),
            Self::Pet => Some(BodySlot::Pet),
            Self::Nameplate => Some(BodySlot::Nameplate),
            // Moments only allow `effect_b`, which their `allowed_slots` say
            Self::Effect => Some(BodySlot::EffectA),
            Self::Emote | Self::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CosmeticVariant {
    pub id: i32,
    pub name: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub allowed_slots: Vec<BodySlot>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
    /// The colorway or nameplate variant this picks from a shared bundle
    #[serde(default)]
    pub variant_key: Option<String>,
    #[serde(default)]
    pub hash: String,
}

/// Group ids and ungrouped cosmetic ids overlap, so an id alone is ambiguous
pub type GroupKey = (i32, bool);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CosmeticGroup {
    pub id: i32,
    #[serde(default)]
    pub grouped: bool,
    #[serde(rename = "type")]
    pub kind: CosmeticType,
    pub name: String,
    #[serde(default)]
    pub allowed_slots: Vec<BodySlot>,
    #[serde(default)]
    pub variants: Vec<CosmeticVariant>,
}

impl CosmeticGroup {
    pub fn key(&self) -> GroupKey {
        (self.id, self.grouped)
    }

    pub fn ui_variants(&self) -> Vec<&CosmeticVariant> {
        let mut seen: Vec<&str> = Vec::new();
        let mut out = Vec::new();
        for variant in &self.variants {
            if !seen.contains(&variant.name.as_str()) {
                seen.push(variant.name.as_str());
                out.push(variant);
            }
        }
        out
    }

    pub fn variant_for_skin(&self, variant_id: i32, slim: bool) -> i32 {
        let Some(current) = self.variants.iter().find(|v| v.id == variant_id) else {
            return variant_id;
        };
        if current.model.is_none() {
            return variant_id;
        }
        let wanted = if slim { "slim" } else { "wide" };
        self.variants
            .iter()
            .find(|v| v.name == current.name && v.model.as_deref() == Some(wanted))
            .map_or(variant_id, |v| v.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EmoteInfo {
    pub id: i32,
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct PlayerCosmetics {
    #[serde(default)]
    pub cosmetics: Vec<CosmeticGroup>,
    #[serde(default)]
    pub emotes: Vec<EmoteInfo>,
    #[serde(default)]
    pub equipped: HashMap<BodySlot, i32>,
    #[serde(default)]
    pub particle_color: Option<i32>,
    #[serde(default)]
    pub expiring: HashMap<i32, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkinModel {
    Classic,
    Slim,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SkinInfo {
    pub id: i32,
    pub name: String,
    pub model: SkinModel,
    pub url: String,
    pub hash: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SkinList {
    pub skins: Vec<SkinInfo>,
    pub limit: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OutfitInfo {
    pub id: i32,
    pub name: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub skin_id: Option<i32>,
    #[serde(default)]
    pub mojang_cape_id: Option<String>,
    #[serde(default)]
    pub particle_color: Option<i32>,
    #[serde(default)]
    pub blank: bool,
    #[serde(default)]
    pub equipped: HashMap<BodySlot, i32>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OutfitList {
    pub outfits: Vec<OutfitInfo>,
    pub active_outfit_id: Option<i32>,
    pub limit: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AppliedOutfit {
    pub outfit: OutfitInfo,
    pub skin: Option<SkinInfo>,
    #[serde(default)]
    pub adopted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct OutfitUpdate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skin_id: Option<Option<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mojang_cape_id: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub particle_color: Option<Option<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blank: Option<bool>,
}

pub(crate) fn client() -> Result<&'static reqwest::Client, PlusError> {
    CLIENT
        .as_ref()
        .map_err(|err| PlusError::Client(err.clone()))
}

pub(crate) async fn token_for(
    account: &MinecraftAccount,
    stale: Option<&str>,
) -> Result<String, PlusError> {
    let key = (base_url(), account.id);
    let mut tokens = TOKENS.lock().await;
    let cached = tokens
        .get(&key)
        .filter(|(token, _)| stale != Some(token.as_str()))
        .cloned();
    if let Some((token, issued)) = &cached
        && issued.elapsed() < TOKEN_LIFETIME
    {
        return Ok(token.clone());
    }

    let renewable = cached
        .filter(|(_, issued)| issued.elapsed() < TOKEN_EXPIRY)
        .map(|(token, _)| token);
    let token = match renewable {
        Some(token) => match refresh(client()?, &token).await {
            Ok(token) => token,
            Err(err) if err.status().is_some_and(|status| (400..500).contains(&status)) => {
                login(client()?, account).await?
            }
            Err(err) => return Err(err),
        },
        None => login(client()?, account).await?,
    };
    tokens.insert(key, (token.clone(), Instant::now()));
    Ok(token)
}

pub async fn launch_token(account: &MinecraftAccount) -> Option<String> {
    if plus_blocked() || !account.is_microsoft() {
        return None;
    }

    match tokio::time::timeout(HANDOFF_TIMEOUT, token_for(account, None)).await {
        Ok(Ok(token)) => Some(token),
        Ok(Err(err)) => {
            tracing::debug!("[plus] no token to hand to the game: {err}");
            None
        }
        Err(_) => None,
    }
}

pub(crate) async fn forget_token(account: Uuid) {
    TOKENS
        .lock()
        .await
        .retain(|(_, owner), _| *owner != account);
}

pub(crate) async fn send_authorized(
    account: &MinecraftAccount,
    method: Method,
    path: &str,
    body: Option<&serde_json::Value>,
) -> Result<reqwest::Response, PlusError> {
    send_to(account, method, &format!("{}{path}", base_url()), body).await
}

pub(crate) async fn send_to(
    account: &MinecraftAccount,
    method: Method,
    url: &str,
    body: Option<&serde_json::Value>,
) -> Result<reqwest::Response, PlusError> {
    if plus_blocked() {
        return Err(PlusError::ConsentRequired);
    }
    if !account.is_microsoft() {
        return Err(PlusError::OfflineAccount);
    }

    let mut stale: Option<String> = None;
    loop {
        let token = token_for(account, stale.as_deref()).await?;
        let mut request = client()?
            .request(method.clone(), url)
            .timeout(REQUEST_TIMEOUT)
            .bearer_auth(&token)
            .header("Accept", "application/json");
        if let Some(body) = body {
            request = request.json(body);
        }

        let response = request.send().await?;
        if response.status() == StatusCode::UNAUTHORIZED && stale.is_none() {
            stale = Some(token);
            continue;
        }
        if !response.status().is_success() {
            return Err(PlusError::Api {
                status: response.status().as_u16(),
                body: response.text().await.unwrap_or_default(),
            });
        }
        return Ok(response);
    }
}

pub(crate) async fn json_authorized<T: DeserializeOwned>(
    account: &MinecraftAccount,
    method: Method,
    path: &str,
    body: Option<&serde_json::Value>,
) -> Result<T, PlusError> {
    Ok(send_authorized(account, method, path, body)
        .await?
        .json::<T>()
        .await?)
}

pub async fn fetch_player(account: &MinecraftAccount) -> Result<PlayerCosmetics, PlusError> {
    json_authorized(account, Method::GET, "/cosmetics/player", None).await
}

pub async fn set_equipped(
    account: &MinecraftAccount,
    changes: &HashMap<BodySlot, Option<i32>>,
) -> Result<(), PlusError> {
    let body = serde_json::json!({ "equipped": changes });
    send_authorized(account, Method::PUT, "/cosmetics/player", Some(&body)).await?;
    Ok(())
}

pub async fn list_outfits(account: &MinecraftAccount) -> Result<OutfitList, PlusError> {
    json_authorized(account, Method::GET, "/outfits", None).await
}

pub async fn create_outfit(
    account: &MinecraftAccount,
    skin_id: Option<i32>,
    mojang_cape_id: Option<&str>,
    particle_color: Option<i32>,
) -> Result<OutfitInfo, PlusError> {
    let body = serde_json::json!({
        "skin_id": skin_id,
        "mojang_cape_id": mojang_cape_id,
        "particle_color": particle_color,
    });
    json_authorized(account, Method::POST, "/outfits", Some(&body)).await
}

pub async fn update_outfit(
    account: &MinecraftAccount,
    id: i32,
    changes: &OutfitUpdate,
) -> Result<OutfitInfo, PlusError> {
    let body = serde_json::json!(changes);
    json_authorized(
        account,
        Method::PATCH,
        &format!("/outfits/{id}"),
        Some(&body),
    )
    .await
}

pub async fn delete_outfit(account: &MinecraftAccount, id: i32) -> Result<(), PlusError> {
    send_authorized(account, Method::DELETE, &format!("/outfits/{id}"), None).await?;
    Ok(())
}

pub async fn apply_outfit(account: &MinecraftAccount, id: i32) -> Result<AppliedOutfit, PlusError> {
    json_authorized(account, Method::POST, &format!("/outfits/{id}/apply"), None).await
}

pub async fn list_skins(account: &MinecraftAccount) -> Result<SkinList, PlusError> {
    json_authorized(account, Method::GET, "/skins", None).await
}

pub async fn add_skin(
    account: &MinecraftAccount,
    texture_hash: &str,
    model: SkinModel,
    name: Option<&str>,
) -> Result<SkinInfo, PlusError> {
    let body = serde_json::json!({
        "texture_hash": texture_hash,
        "model": model,
        "name": name,
    });
    json_authorized(account, Method::POST, "/skins", Some(&body)).await
}

pub async fn update_skin(
    account: &MinecraftAccount,
    id: i32,
    changes: &serde_json::Value,
) -> Result<SkinInfo, PlusError> {
    json_authorized(
        account,
        Method::PATCH,
        &format!("/skins/{id}"),
        Some(changes),
    )
    .await
}

pub async fn delete_skin(account: &MinecraftAccount, id: i32) -> Result<(), PlusError> {
    send_authorized(account, Method::DELETE, &format!("/skins/{id}"), None).await?;
    Ok(())
}

pub(crate) async fn send_download(
    url: &str,
    timeout: Duration,
) -> Result<ResumableResponse, PlusError> {
    if plus_blocked() {
        return Err(PlusError::ConsentRequired);
    }
    let plus = crate::client().ok_or(PlusError::NotConnected)?;
    let mut request = Request::new(Method::GET, url.parse()?);
    *request.timeout_mut() = Some(timeout);
    Ok(plus.net.send_resumable(request).await?)
}

pub async fn download(url: &str) -> Result<Bytes, PlusError> {
    let response = send_download(url, DOWNLOAD_TIMEOUT).await?;
    if !response.status.is_success() {
        return Err(PlusError::Api {
            status: response.status.as_u16(),
            body: String::new(),
        });
    }
    Ok(response.bytes().await?)
}

pub async fn cape_texture(url: &str, cape: bool) -> Result<(Bytes, Option<Bytes>), PlusError> {
    let bytes = download(url).await?;
    if !bytes.starts_with(b"PK") {
        return Ok((bytes, None));
    }

    let entries = polyio::read_zip_bytes_entries(bytes.to_vec(), |name| {
        let file = file_name(name).to_ascii_lowercase();
        !is_resource_fork(name) && file.ends_with(".png") && !file.ends_with(".idx.png")
    })
    .await
    .map_err(|err| PlusError::Asset(err.to_string()))?;
    let mut names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
    names.sort_unstable();
    let preferred = |name: &&str| !(name.starts_with("textures/") || name.contains("/textures/"));
    let texture = cape
        .then(|| cape_base(&names))
        .flatten()
        .or_else(|| {
            names
                .iter()
                .copied()
                .filter(|name| !cape || cape_glow_stem(name).is_none())
                .min_by_key(preferred)
        })
        .or_else(|| names.iter().copied().min_by_key(preferred))
        .ok_or_else(|| PlusError::Asset("the cape has no texture".into()))?;
    let data = |wanted: &str| {
        entries
            .iter()
            .find(|(name, _)| name == wanted)
            .map(|(_, data)| Bytes::copy_from_slice(data))
    };
    let base = data(texture).unwrap_or_default();
    let glow = cape
        .then(|| cape_glow(&names, texture))
        .flatten()
        .and_then(data);
    Ok((base, glow))
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn is_resource_fork(path: &str) -> bool {
    path.contains("__MACOSX") || file_name(path).starts_with("._")
}

pub fn cape_base<'a>(names: &[&'a str]) -> Option<&'a str> {
    names
        .iter()
        .copied()
        .filter(|name| file_name(name).eq_ignore_ascii_case("cape.png"))
        .min()
}

const CAPE_GLOW_SUFFIXES: [&str; 4] = ["_glow.png", ".glow.png", "_emissive.png", ".emissive.png"];

pub fn cape_glow_stem(path: &str) -> Option<String> {
    let file = file_name(path).to_ascii_lowercase();
    CAPE_GLOW_SUFFIXES
        .iter()
        .find_map(|suffix| file.strip_suffix(suffix).map(str::to_string))
}

pub fn cape_glow<'a>(names: &[&'a str], texture: &str) -> Option<&'a str> {
    let stem = |path: &str| {
        let file = file_name(path).to_ascii_lowercase();
        match file.rsplit_once('.') {
            Some((stem, _)) => stem.to_string(),
            None => file,
        }
    };
    let mut sorted = names.to_vec();
    sorted.sort_unstable();
    let glows: Vec<(&str, String)> = sorted
        .iter()
        .filter(|name| **name != texture)
        .filter_map(|name| Some((*name, cape_glow_stem(name)?)))
        .collect();
    let stems: Vec<String> = sorted.iter().map(|name| stem(name)).collect();
    let texture = stem(texture);
    glows
        .iter()
        .find(|(_, glow)| *glow == texture)
        .or_else(|| glows.iter().find(|(_, glow)| !stems.contains(glow)))
        .map(|(name, _)| *name)
}

fn add_glow(base: &mut image::RgbaImage, glow: &[u8]) -> bool {
    let Ok(glow) = image::load_from_memory(glow) else {
        return false;
    };
    let glow = glow.to_rgba8();
    if base.dimensions() != glow.dimensions() {
        return false;
    }
    for (pixel, add) in base.pixels_mut().zip(glow.pixels()) {
        let [r, g, b, a] = pixel.0.map(f32::from);
        let [gr, gg, gb, ga] = add.0.map(f32::from);
        let alpha = (a + ga).min(255.);
        if alpha == 0. {
            continue;
        }
        let channel = |base: f32, glow: f32| {
            ((base * a + glow * ga).min(255. * 255.) / alpha)
                .round()
                .min(255.) as u8
        };
        pixel.0 = [channel(r, gr), channel(g, gg), channel(b, gb), alpha as u8];
    }
    true
}

pub async fn bundle_files(url: &str) -> Result<Vec<(String, Bytes)>, PlusError> {
    let bytes = download(url).await?;
    if !bytes.starts_with(b"PK") {
        let name = if bytes.starts_with(b"\x89PNG") {
            "texture.png"
        } else {
            "animation.json"
        };
        return Ok(vec![(name.to_string(), bytes)]);
    }

    let entries = polyio::read_zip_bytes_entries(bytes.to_vec(), |_| true)
        .await
        .map_err(|err| PlusError::Asset(err.to_string()))?;
    Ok(entries
        .into_iter()
        .map(|(name, data)| (name, Bytes::from(data)))
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct StoreTags {
    #[serde(default)]
    pub colors: Vec<String>,
    #[serde(default)]
    pub custom: Vec<String>,
    #[serde(default)]
    pub category: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StoreVariant {
    pub id: i32,
    #[serde(default)]
    pub variant_name: Option<String>,
    #[serde(default)]
    pub model_variant: Option<String>,
    #[serde(default)]
    pub variant_order: i32,
    #[serde(default)]
    pub asset_id: Option<i32>,
    #[serde(default)]
    pub cover_asset_id: Option<i32>,
    /// Looping animated WebP for cosmetics that move
    #[serde(default)]
    pub preview_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SaleInfo {
    #[serde(default)]
    pub price: f32,
    #[serde(default)]
    pub discount: f32,
    #[serde(default)]
    pub percent: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub ends_at: Option<String>,
}

fn sale_final_price(base: Option<f32>, sale: Option<&SaleInfo>) -> Option<f32> {
    match sale {
        Some(sale) => Some(sale.price),
        None => base,
    }
}

fn sale_percent(sale: Option<&SaleInfo>) -> Option<i32> {
    sale.map(|sale| sale.percent).filter(|percent| *percent > 0)
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct StoreItem {
    pub id: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "type")]
    pub kind: CosmeticType,
    #[serde(default)]
    pub base_price: Option<f32>,
    #[serde(default)]
    pub sale: Option<SaleInfo>,
    #[serde(default)]
    pub asset_id: Option<i32>,
    #[serde(default)]
    pub cover_asset_id: Option<i32>,
    #[serde(default)]
    pub preview_url: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub tags: StoreTags,
    #[serde(default)]
    pub variants: Option<Vec<StoreVariant>>,
}

impl StoreItem {
    pub fn variant_list(&self) -> Vec<StoreVariant> {
        match &self.variants {
            Some(variants) if !variants.is_empty() => variants.clone(),
            _ => vec![StoreVariant {
                id: self.id,
                variant_name: Some(self.name.clone()),
                model_variant: None,
                variant_order: 0,
                asset_id: self.asset_id,
                cover_asset_id: self.cover_asset_id,
                preview_url: self.preview_url.clone(),
            }],
        }
    }

    pub fn ui_variants(&self) -> Vec<StoreVariant> {
        let mut list = self.variant_list();
        list.sort_by_key(|variant| variant.variant_order);
        let mut seen: Vec<String> = Vec::new();
        let mut out = Vec::new();
        for variant in list {
            let label = variant
                .variant_name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(self.name.as_str())
                .to_string();
            if !seen.contains(&label) {
                seen.push(label);
                out.push(variant);
            }
        }
        out
    }

    pub fn final_price(&self) -> Option<f32> {
        sale_final_price(self.base_price, self.sale.as_ref())
    }

    pub fn discount_percent(&self) -> Option<i32> {
        sale_percent(self.sale.as_ref())
    }

    pub fn discounted(&self) -> bool {
        self.discount_percent().is_some() && self.final_price().unwrap_or(0.) > 0.
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct StoreSearch {
    #[serde(default)]
    results: Vec<StoreItem>,
}

/// One row of the search bar's live dropdown
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct StoreSuggestion {
    /// The representative variant, the same id `/cosmetics/search` returns
    pub id: i32,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: CosmeticType,
    #[serde(default)]
    pub cover_asset_id: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct SuggestResponse {
    #[serde(default)]
    cosmetics: Vec<StoreSuggestion>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BundleInfo {
    pub id: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub asset_id: Option<i32>,
    #[serde(default)]
    pub base_price: Option<f32>,
    #[serde(default)]
    pub sale: Option<SaleInfo>,
    #[serde(default)]
    pub store_product_id: Option<String>,
}

impl BundleInfo {
    pub fn final_price(&self) -> Option<f32> {
        sale_final_price(self.base_price, self.sale.as_ref())
    }

    pub fn discount_percent(&self) -> Option<i32> {
        sale_percent(self.sale.as_ref())
    }

    pub fn discounted(&self) -> bool {
        self.discount_percent().is_some() && self.final_price().unwrap_or(0.) > 0.
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct BundleSearch {
    #[serde(default)]
    bundles: Vec<BundleInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct StoreView {
    #[serde(default)]
    store_product_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Checkout {
    pub url: String,
    /// The basket was free and already granted, so there is nothing to open
    #[serde(default)]
    pub completed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Transaction {
    pub id: i32,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub amount_minor: Option<i64>,
    #[serde(default)]
    pub currency: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Transactions {
    #[serde(default)]
    transactions: Vec<Transaction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StoreSort {
    Popularity,
    Newest,
}

impl StoreSort {
    fn as_str(self) -> &'static str {
        match self {
            Self::Popularity => "popularity",
            Self::Newest => "newest",
        }
    }
}

pub fn asset_url(id: i32) -> String {
    format!("{}/asset/{id}", base_url())
}

async fn get_public<T: DeserializeOwned>(
    path: &str,
    query: &[(&str, String)],
) -> Result<T, PlusError> {
    if plus_blocked() {
        return Err(PlusError::ConsentRequired);
    }
    let url = reqwest::Url::parse_with_params(
        &format!("{}{path}", base_url()),
        query.iter().map(|(key, value)| (*key, value.as_str())),
    )?;
    let response = client()?
        .get(url)
        .timeout(REQUEST_TIMEOUT)
        .header("Accept", "application/json")
        .send()
        .await?;
    if !response.status().is_success() {
        return Err(PlusError::Api {
            status: response.status().as_u16(),
            body: response.text().await.unwrap_or_default(),
        });
    }
    Ok(response.json::<T>().await?)
}

pub async fn search_store(
    sort: StoreSort,
    kind: Option<CosmeticType>,
    per_page: u32,
) -> Result<Vec<StoreItem>, PlusError> {
    let mut query = vec![
        ("page", "1".to_string()),
        ("nb", per_page.clamp(1, 100).to_string()),
        ("sort", sort.as_str().to_string()),
    ];
    if let Some(kind) = kind
        && let Ok(serde_json::Value::String(name)) = serde_json::to_value(kind)
    {
        query.push(("types", name));
    }
    Ok(get_public::<StoreSearch>("/cosmetics/search", &query)
        .await?
        .results)
}

/// Best store matches for `text` while typing, up to 5
pub async fn suggest_store(text: &str) -> Result<Vec<StoreSuggestion>, PlusError> {
    Ok(
        get_public::<SuggestResponse>("/cosmetics/suggest", &[("text", text.to_string())])
            .await?
            .cosmetics,
    )
}

pub async fn search_bundles(per_page: u32) -> Result<Vec<BundleInfo>, PlusError> {
    let query = [("nb", per_page.clamp(1, 100).to_string())];
    Ok(get_public::<BundleSearch>("/bundles/search", &query)
        .await?
        .bundles)
}

pub async fn store_product_id(id: i32) -> Result<Option<String>, PlusError> {
    Ok(
        get_public::<StoreView>(&format!("/cosmetics/view/{id}"), &[])
            .await?
            .store_product_id
            .filter(|product| !product.trim().is_empty()),
    )
}

pub async fn create_checkout(
    account: &MinecraftAccount,
    products: &[String],
) -> Result<Checkout, PlusError> {
    let body = serde_json::json!({
        "player": account.id.hyphenated().to_string(),
        "products": products,
    });
    json_authorized(account, Method::POST, "/v1/checkout/create", Some(&body)).await
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Granted {
    Cosmetic {
        #[serde(default)]
        cosmetic_ids: Vec<i32>,
        #[serde(default)]
        emote_ids: Vec<i32>,
    },
    Coupon {
        code: String,
    },
    External {
        name: String,
        message: String,
    },
    #[serde(other)]
    Unknown,
}

pub async fn redeem_gift_code(
    account: &MinecraftAccount,
    code: &str,
) -> Result<Vec<Granted>, PlusError> {
    let body = serde_json::json!({ "code": code });
    json_authorized(account, Method::POST, "/v1/gift-codes/redeem", Some(&body)).await
}

pub async fn transactions(account: &MinecraftAccount) -> Result<Vec<Transaction>, PlusError> {
    let mut list =
        json_authorized::<Transactions>(account, Method::GET, "/transactions/player", None)
            .await?
            .transactions;
    list.sort_by_key(|entry| std::cmp::Reverse(entry.id));
    Ok(list)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwatchArt {
    Picture(Bytes),
    Stripes(Vec<[u8; 3]>),
}

const CAPE_TEXTURE_WIDTH: f32 = 64.;
const LEGACY_CAPE_TEXTURE_WIDTH: f32 = 22.;
const MAX_STRIPES: usize = 3;
const MIN_STRIPE_SHARE: f32 = 0.08;

pub async fn swatch_art(url: &str, cape: bool) -> Result<SwatchArt, PlusError> {
    let (bytes, glow) = cape_texture(url, cape).await?;
    tokio::task::spawn_blocking(move || build_swatch(&bytes, glow.as_deref(), cape))
        .await
        .map_err(|err| PlusError::Asset(err.to_string()))?
}

pub fn build_swatch(bytes: &[u8], glow: Option<&[u8]>, cape: bool) -> Result<SwatchArt, PlusError> {
    let mut image = image::load_from_memory(bytes)
        .map_err(|err| PlusError::Asset(err.to_string()))?
        .to_rgba8();
    if let Some(glow) = glow {
        add_glow(&mut image, glow);
    }
    if cape {
        let unit = if image.width() as f32 >= CAPE_TEXTURE_WIDTH {
            image.width() as f32 / CAPE_TEXTURE_WIDTH
        } else {
            image.width() as f32 / LEGACY_CAPE_TEXTURE_WIDTH
        };
        let offset = unit as u32;
        let width = (unit * 10.) as u32;
        let height = (unit * 16.) as u32;
        if width == 0
            || height == 0
            || offset + width > image.width()
            || offset + height > image.height()
        {
            return Err(PlusError::Asset("the cape texture is too small".into()));
        }
        let front = image::imageops::crop_imm(&image, offset, offset, width, height).to_image();
        let mut png = std::io::Cursor::new(Vec::new());
        front
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|err| PlusError::Asset(err.to_string()))?;
        return Ok(SwatchArt::Picture(Bytes::from(png.into_inner())));
    }

    let mut counts: HashMap<[u8; 3], u32> = HashMap::new();
    let mut total = 0u32;
    for pixel in image.pixels() {
        let [r, g, b, a] = pixel.0;
        if a < 128 {
            continue;
        }
        let bucket = [(r & 0xF0) | 0x08, (g & 0xF0) | 0x08, (b & 0xF0) | 0x08];
        *counts.entry(bucket).or_default() += 1;
        total += 1;
    }
    if total == 0 {
        return Err(PlusError::Asset("the texture is empty".into()));
    }
    let mut ranked: Vec<([u8; 3], u32)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let colors: Vec<[u8; 3]> = ranked
        .into_iter()
        .filter(|(_, count)| *count as f32 >= total as f32 * MIN_STRIPE_SHARE)
        .take(MAX_STRIPES)
        .map(|(color, _)| color)
        .collect();
    if colors.is_empty() {
        return Err(PlusError::Asset("no dominant colours".into()));
    }
    Ok(SwatchArt::Stripes(colors))
}

pub fn texture_hash(url: &str) -> Option<String> {
    let hash = url
        .trim_end_matches('/')
        .rsplit('/')
        .next()?
        .to_ascii_lowercase();
    (32..=64)
        .contains(&hash.len())
        .then_some(())
        .filter(|()| hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|()| hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_player_cosmetics() {
        let json = r#"{
            "cosmetics": [{
                "id": 4, "type": "cape", "name": "Pride", "allowed_slots": ["cape"],
                "variants": [{"id": 9, "name": "Blue", "allowed_slots": ["cape"], "hash": "x",
                    "cover_url": "https://example.com/c.png"}]
            }, {
                "id": 5, "type": "future_thing", "name": "New", "allowed_slots": ["future_slot"], "variants": []
            }],
            "emotes": [{"id": 30, "name": "Wave", "hash": "y"}],
            "equipped": {"cape": 9},
            "particle_color": null,
            "expiring": {}
        }"#;
        let player: PlayerCosmetics = serde_json::from_str(json).unwrap();
        assert_eq!(player.cosmetics[0].kind, CosmeticType::Cape);
        assert_eq!(player.cosmetics[1].kind, CosmeticType::Unknown);
        assert_eq!(player.cosmetics[1].allowed_slots, vec![BodySlot::Unknown]);
        assert_eq!(player.equipped.get(&BodySlot::Cape), Some(&9));
        assert_eq!(
            player.cosmetics[0].variants[0].cover_url.as_deref(),
            Some("https://example.com/c.png")
        );
    }

    #[test]
    fn parses_nameplates_and_effects() {
        let json = r#"{"cosmetics": [
            {"id": 4, "grouped": true, "type": "nameplate", "name": "Plate", "allowed_slots": ["nameplate"],
             "variants": [{"id": 9, "name": "Gold", "allowed_slots": ["nameplate"], "variant_key": "gold"}]},
            {"id": 4, "grouped": false, "type": "effect", "name": "Moment", "allowed_slots": ["effect_b"],
             "variants": [{"id": 4, "name": "Moment", "allowed_slots": ["effect_b"]}]}
        ], "equipped": {"nameplate": 9, "effect_a": 1, "effect_b": 4, "tail": 2}}"#;
        let player: PlayerCosmetics = serde_json::from_str(json).unwrap();
        let [plate, moment] = &player.cosmetics[..] else {
            panic!("expected two groups");
        };
        assert_ne!(plate.key(), moment.key());
        assert_eq!(plate.kind, CosmeticType::Nameplate);
        assert_eq!(plate.variants[0].variant_key.as_deref(), Some("gold"));
        assert_eq!(moment.kind, CosmeticType::Effect);
        assert_eq!(player.equipped.len(), 4);
        assert_eq!(player.equipped.get(&BodySlot::EffectB), Some(&4));
        assert_eq!(player.equipped.get(&BodySlot::Tail), Some(&2));
    }

    #[test]
    fn serializes_equip_changes() {
        let changes = HashMap::from([(BodySlot::LeftHand, None), (BodySlot::Cape, Some(3))]);
        let body = serde_json::json!({ "equipped": changes });
        assert_eq!(body["equipped"]["cape"], 3);
        assert!(body["equipped"]["left_hand"].is_null());
    }

    #[test]
    fn parses_outfits() {
        let json = r#"{"outfits": [{"id": 1, "name": "Outfit #1", "favorite": false, "skin_id": null,
            "mojang_cape_id": null, "particle_color": null, "blank": true, "equipped": {"hat": 2},
            "created_at": "", "updated_at": ""}], "active_outfit_id": 1, "limit": 128}"#;
        let list: OutfitList = serde_json::from_str(json).unwrap();
        assert!(list.outfits[0].blank);
        assert_eq!(list.outfits[0].equipped.get(&BodySlot::Hat), Some(&2));
    }

    #[test]
    fn parses_applied_outfit() {
        let json = r#"{"outfit": {"id": 2, "name": "Outfit #2"}, "skin": null, "adopted": true}"#;
        let applied: AppliedOutfit = serde_json::from_str(json).unwrap();
        assert!(applied.adopted);
        assert!(!applied.outfit.blank);

        let json = r#"{"outfit": {"id": 2, "name": "Outfit #2"}, "skin": null}"#;
        let applied: AppliedOutfit = serde_json::from_str(json).unwrap();
        assert!(!applied.adopted);
    }

    #[test]
    fn serializes_outfit_update() {
        let adopt = OutfitUpdate {
            skin_id: Some(None),
            mojang_cape_id: Some(Some("cape".into())),
            blank: Some(false),
            ..Default::default()
        };
        assert_eq!(
            serde_json::json!(adopt),
            serde_json::json!({ "skin_id": null, "mojang_cape_id": "cape", "blank": false })
        );

        let rename = OutfitUpdate {
            name: Some("Outfit".into()),
            ..Default::default()
        };
        assert_eq!(
            serde_json::json!(rename),
            serde_json::json!({ "name": "Outfit" })
        );
    }

    #[test]
    fn builds_cape_front_and_stripes() {
        let mut cape = image::RgbaImage::new(64, 32);
        for (x, y, pixel) in cape.enumerate_pixels_mut() {
            *pixel = if (1..11).contains(&x) && (1..17).contains(&y) {
                image::Rgba([200, 30, 30, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            };
        }
        let mut png = std::io::Cursor::new(Vec::new());
        cape.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let bytes = png.into_inner();

        match build_swatch(&bytes, None, true).unwrap() {
            SwatchArt::Picture(front) => {
                let decoded = image::load_from_memory(&front).unwrap();
                assert_eq!((decoded.width(), decoded.height()), (10, 16));
            }
            other => panic!("expected a picture, got {other:?}"),
        }
        match build_swatch(&bytes, None, false).unwrap() {
            SwatchArt::Stripes(colors) => assert_eq!(colors, vec![[0xC8, 0x18, 0x18]]),
            other => panic!("expected stripes, got {other:?}"),
        }
    }

    #[test]
    fn parses_sale_info() {
        let json = r#"{"id": 1, "name": "Cape", "type": "cape", "base_price": 10.0,
            "sale": {"price": 7.5, "discount": 2.5, "percent": 25, "name": "Spring", "ends_at": "2026-12-01"}}"#;
        let item: StoreItem = serde_json::from_str(json).unwrap();
        let sale = item.sale.as_ref().unwrap();
        assert_eq!(sale.percent, 25);
        assert_eq!(sale.name, "Spring");
        assert_eq!(sale.ends_at.as_deref(), Some("2026-12-01"));
        assert_eq!(item.final_price(), Some(7.5));
        assert_eq!(item.discount_percent(), Some(25));
        assert!(item.discounted());

        let json = r#"{"id": 2, "name": "Hat", "type": "hat", "base_price": 4.0}"#;
        let item: StoreItem = serde_json::from_str(json).unwrap();
        assert!(item.sale.is_none());
        assert_eq!(item.final_price(), Some(4.0));
        assert_eq!(item.discount_percent(), None);
        assert!(!item.discounted());
    }

    #[test]
    fn bundle_sale_prices() {
        let json = r#"{"id": 3, "name": "Pack", "base_price": 20.0,
            "sale": {"price": 15.0, "discount": 5.0, "percent": 25}}"#;
        let bundle: BundleInfo = serde_json::from_str(json).unwrap();
        assert_eq!(bundle.final_price(), Some(15.0));
        assert_eq!(bundle.discount_percent(), Some(25));
        assert!(bundle.discounted());

        let json = r#"{"id": 4, "name": "Pack", "base_price": 20.0, "sale": {"price": 20.0, "percent": 0}}"#;
        let bundle: BundleInfo = serde_json::from_str(json).unwrap();
        assert_eq!(bundle.discount_percent(), None);
        assert!(!bundle.discounted());
    }

    #[test]
    fn store_ui_variants_dedupe() {
        let json = r#"{"id": 1, "name": "Cape", "type": "cape", "variants": [
            {"id": 12, "variant_name": "Blue", "variant_order": 2},
            {"id": 10, "variant_name": " Red ", "variant_order": 1, "model_variant": "wide"},
            {"id": 11, "variant_name": "Red", "variant_order": 1, "model_variant": "slim"},
            {"id": 13, "variant_name": "  ", "variant_order": 3}
        ]}"#;
        let item: StoreItem = serde_json::from_str(json).unwrap();
        let ids: Vec<i32> = item.ui_variants().iter().map(|v| v.id).collect();
        assert_eq!(ids, vec![10, 12, 13]);

        let json = r#"{"id": 5, "name": "Solo", "type": "hat"}"#;
        let item: StoreItem = serde_json::from_str(json).unwrap();
        let ids: Vec<i32> = item.ui_variants().iter().map(|v| v.id).collect();
        assert_eq!(ids, vec![5]);
    }

    fn skin_group() -> CosmeticGroup {
        let json = r#"{"id": 1, "type": "hat", "name": "Hat", "variants": [
            {"id": 1, "name": "Red", "model": "wide"},
            {"id": 2, "name": "Red", "model": "slim"},
            {"id": 3, "name": "Blue", "model": "wide"},
            {"id": 4, "name": "Green"},
            {"id": 5, "name": "Green"}
        ]}"#;
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn cosmetic_ui_variants_dedupe() {
        let group = skin_group();
        let ids: Vec<i32> = group.ui_variants().iter().map(|v| v.id).collect();
        assert_eq!(ids, vec![1, 3, 4]);
    }

    #[test]
    fn variant_for_skin_picks_sibling() {
        let group = skin_group();
        assert_eq!(group.variant_for_skin(1, true), 2);
        assert_eq!(group.variant_for_skin(2, false), 1);
        assert_eq!(group.variant_for_skin(1, false), 1);
        assert_eq!(group.variant_for_skin(3, true), 3);
        assert_eq!(group.variant_for_skin(4, true), 4);
        assert_eq!(group.variant_for_skin(99, true), 99);
    }

    #[test]
    fn parses_pet_slot() {
        let slot: BodySlot = serde_json::from_str("\"pet\"").unwrap();
        assert_eq!(slot, BodySlot::Pet);
        assert_eq!(CosmeticType::Pet.default_slot(), Some(BodySlot::Pet));
        assert_eq!(
            CosmeticType::Glove.default_slot(),
            Some(BodySlot::RightHand)
        );
        assert_eq!(CosmeticType::Emote.default_slot(), None);
    }

    #[test]
    fn extracts_texture_hashes() {
        let hash = "1a4af718455d4aab528e7a61f86fa25e6a369d1768dcb13f7df319a713eb810b";
        assert_eq!(
            texture_hash(&format!("https://textures.minecraft.net/texture/{hash}")).as_deref(),
            Some(hash)
        );
        assert_eq!(texture_hash("https://example.com/not-a-hash"), None);
    }

    #[test]
    fn picks_the_glow_named_after_the_cape() {
        let names = ["cape.png", "cape_glow.png", "zzz_glow.png"];
        assert_eq!(cape_glow(&names, "cape.png"), Some("cape_glow.png"));
        let named = [
            "cape_red.png",
            "cape_red_glow.png",
            "cape_blue.png",
            "cape_blue.emissive.png",
        ];
        assert_eq!(
            cape_glow(&named, "cape_blue.png"),
            Some("cape_blue.emissive.png")
        );
        assert_eq!(
            cape_glow(&["art.png", "art_glow.png", "cape.png"], "cape.png"),
            None
        );
        assert_eq!(cape_glow(&["cape.png"], "cape.png"), None);
        assert_eq!(cape_glow(&["halo_glow.png"], "halo_glow.png"), None);
    }

    #[test]
    fn swatches_add_the_glow() {
        let image = |pixel: [u8; 4]| image::RgbaImage::from_pixel(2, 1, image::Rgba(pixel));
        let mut glow = std::io::Cursor::new(Vec::new());
        image([200, 100, 50, 255])
            .write_to(&mut glow, image::ImageFormat::Png)
            .unwrap();
        let glow = glow.into_inner();
        let added = |pixel: [u8; 4]| {
            let mut base = image(pixel);
            assert!(add_glow(&mut base, &glow));
            base.get_pixel(0, 0).0
        };
        assert_eq!(added([0, 0, 0, 0]), [200, 100, 50, 255]);
        assert_eq!(added([100, 200, 0, 255]), [255, 255, 50, 255]);

        assert!(!add_glow(&mut image::RgbaImage::new(4, 4), &glow));
        assert!(!add_glow(&mut image([0; 4]), b"not a png"));
    }
}
