use std::collections::BTreeMap;
use std::path::Path;

use oneclient_common::domain::GameLoader;
use oneclient_events::VersionRange;
use serde::Deserialize;

const MAX_DESCRIPTION: usize = 600;
const MAX_DESCRIPTION_WINDOW: usize = MAX_DESCRIPTION * 8;

const FABRIC: &str = "fabric.mod.json";
const QUILT: &str = "quilt.mod.json";
const NEOFORGE: &str = "META-INF/neoforge.mods.toml";
const FORGE: &str = "META-INF/mods.toml";
const LEGACY_FORGE: &str = "mcmod.info";

const MANIFESTS: [&str; 5] = [FABRIC, QUILT, NEOFORGE, FORGE, LEGACY_FORGE];
const JAR_MANIFEST: &str = "META-INF/MANIFEST.MF";
const JAR_VERSION_PLACEHOLDER: &str = "${file.jarVersion}";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct JarManifest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub authors: Vec<String>,
    pub icon_entry: Option<String>,
    pub mod_id: Option<String>,
    pub version: Option<String>,
}

impl JarManifest {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.description.is_none()
            && self.authors.is_empty()
            && self.icon_entry.is_none()
    }

    #[must_use]
    pub fn author_line(&self) -> String {
        self.authors.join(", ")
    }

    fn fill_from(&mut self, other: Self) {
        if self.name.is_none() {
            self.name = other.name;
        }
        if self.description.is_none() {
            self.description = other.description;
        }
        if self.authors.is_empty() {
            self.authors = other.authors;
        }
        if self.icon_entry.is_none() {
            self.icon_entry = other.icon_entry;
        }
        if self.mod_id.is_none() {
            self.mod_id = other.mod_id;
        }
        if self.version.is_none() {
            self.version = other.version;
        }
    }
}

#[tracing::instrument(level = "debug", fields(jar = %jar.display()))]
pub async fn read_jar_manifest(jar: &Path) -> JarManifest {
    let entries = match polyio::read_zip_file_entries(jar, |name| MANIFESTS.contains(&name)).await {
        Ok(entries) => entries,
        Err(err) => {
            tracing::debug!("could not read {}: {err}", jar.display());
            return JarManifest::default();
        }
    };

    let mut out = JarManifest::default();
    for wanted in MANIFESTS {
        let Some((_, bytes)) = entries.iter().find(|(name, _)| name == wanted) else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(bytes) else {
            continue;
        };

        let parsed = match wanted {
            FABRIC => parse_fabric(text),
            QUILT => parse_quilt(text),
            NEOFORGE | FORGE => parse_forge(text),
            _ => parse_legacy_forge(text),
        };

        match parsed {
            Some(parsed) => out.fill_from(parsed),
            None => tracing::debug!("{wanted} in {} did not parse", jar.display()),
        }
    }

    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JarModId {
    pub id: String,
    pub version: Option<String>,
}

#[tracing::instrument(level = "debug", fields(jar = %jar.display()))]
pub async fn read_jar_mod_id(jar: &Path) -> Option<JarModId> {
    let entries = polyio::read_zip_file_entries(jar, |name| MANIFESTS.contains(&name))
        .await
        .inspect_err(|err| tracing::debug!("could not read {}: {err}", jar.display()))
        .ok()?;

    MANIFESTS.into_iter().find_map(|wanted| {
        let (_, bytes) = entries.iter().find(|(name, _)| name == wanted)?;
        parse_mod(wanted, std::str::from_utf8(bytes).ok()?)
    })
}

const MAX_BUNDLED_JARS: usize = 64;

#[tracing::instrument(level = "debug", fields(jar = %jar.display()))]
pub async fn read_jar_bundled_mod_ids(jar: &Path) -> Vec<JarModId> {
    let Ok(entries) = polyio::read_zip_file_entries(jar, |name| name == FABRIC).await else {
        return Vec::new();
    };

    let Some(json) = entries
        .first()
        .and_then(|(_, bytes)| serde_json::from_slice::<serde_json::Value>(bytes).ok())
    else {
        return Vec::new();
    };

    let bundled: Vec<String> = json
        .pointer("/jars")
        .and_then(serde_json::Value::as_array)
        .map(|jars| {
            jars.iter()
                .filter_map(|entry| entry.get("file")?.as_str().map(str::to_owned))
                .take(MAX_BUNDLED_JARS)
                .collect()
        })
        .unwrap_or_default();

    if bundled.is_empty() {
        return Vec::new();
    }

    let Ok(mut cursor) =
        polyio::ZipEntryCursor::open(jar, |name| bundled.iter().any(|file| file == name)).await
    else {
        return Vec::new();
    };

    let mut found = Vec::new();
    for file in &bundled {
        let Ok(bytes) = cursor.read(file).await else {
            continue;
        };
        let Ok(manifest) =
            polyio::try_read_zip_entry_bytes(std::io::Cursor::new(bytes), FABRIC).await
        else {
            continue;
        };

        if let Some(id) = std::str::from_utf8(&manifest)
            .ok()
            .and_then(|text| parse_mod(FABRIC, text))
        {
            found.push(id);
        }
    }

    found
}

fn parse_mod(manifest: &str, text: &str) -> Option<JarModId> {
    let (id, version) = match manifest {
        NEOFORGE | FORGE => {
            let id = toml::from_str::<toml::Value>(text)
                .ok()?
                .get("mods")?
                .get(0)?
                .get("modId")?
                .as_str()?
                .to_owned();
            (id, None)
        }
        _ => {
            let json: serde_json::Value = serde_json::from_str(text).ok()?;
            let pointers: &[&str] = match manifest {
                FABRIC => &["/id"],
                QUILT => &["/quilt_loader/id"],
                _ => &["/0/modid", "/modList/0/modid"],
            };
            let id = pointers
                .iter()
                .find_map(|pointer| json.pointer(pointer)?.as_str())?
                .to_owned();
            let version = (manifest == FABRIC)
                .then(|| json.pointer("/version")?.as_str().map(str::to_owned))
                .flatten();
            (id, version)
        }
    };

    Some(JarModId {
        id: clean(Some(id)).filter(|id| !is_placeholder_id(id))?,
        version: clean(version).filter(|version| !version.contains('$')),
    })
}

fn is_placeholder_id(id: &str) -> bool {
    id.contains('$') || id.eq_ignore_ascii_case("examplemod")
}

#[tracing::instrument(level = "debug", fields(jar = %jar.display()))]
pub async fn read_jar_loader(jar: &Path) -> Option<GameLoader> {
    let entries = polyio::read_zip_file_entries(jar, |name| MANIFESTS.contains(&name))
        .await
        .inspect_err(|err| tracing::debug!("could not read {}: {err}", jar.display()))
        .ok()?;
    let has = |wanted: &str| entries.iter().any(|(name, _)| name == wanted);

    let fabric_family = has(FABRIC) || has(QUILT);
    let forge_family = has(FORGE) || has(LEGACY_FORGE) || has(NEOFORGE);
    if fabric_family && forge_family {
        return None;
    }

    [
        (FABRIC, GameLoader::Fabric),
        (QUILT, GameLoader::Quilt),
        (FORGE, GameLoader::Forge),
        (LEGACY_FORGE, GameLoader::Forge),
        (NEOFORGE, GameLoader::NeoForge),
    ]
    .into_iter()
    .find(|(wanted, _)| has(wanted))
    .map(|(_, loader)| loader)
}

#[tracing::instrument(level = "debug", fields(jar = %jar.display()))]
pub async fn read_jar_icon(jar: &Path, entry: &str) -> Option<Vec<u8>> {
    let entry = entry.to_string();
    let found = polyio::read_zip_file_entries(jar, |name| name == entry)
        .await
        .inspect_err(|err| tracing::debug!("no icon in {}: {err}", jar.display()))
        .ok()?;

    found.into_iter().next().map(|(_, bytes)| bytes)
}

#[must_use]
pub fn parse_fabric(text: &str) -> Option<JarManifest> {
    #[derive(Deserialize)]
    struct FabricMod {
        id: Option<String>,
        version: Option<String>,
        name: Option<String>,
        description: Option<String>,
        #[serde(default)]
        authors: Vec<serde_json::Value>,
        icon: Option<Icon>,
    }

    let parsed: FabricMod = serde_json::from_str(text).ok()?;

    Some(JarManifest {
        name: clean(parsed.name),
        description: clean_description(parsed.description),
        authors: people(parsed.authors),
        icon_entry: parsed.icon.and_then(Icon::path).and_then(entry_path),
        mod_id: clean(parsed.id),
        version: real_version(parsed.version),
    })
}

#[must_use]
pub fn parse_quilt(text: &str) -> Option<JarManifest> {
    #[derive(Deserialize)]
    struct QuiltMod {
        quilt_loader: QuiltLoader,
    }

    #[derive(Deserialize)]
    struct QuiltLoader {
        id: Option<String>,
        version: Option<String>,
        metadata: Option<QuiltMetadata>,
    }

    #[derive(Deserialize, Default)]
    struct QuiltMetadata {
        name: Option<String>,
        description: Option<String>,
        #[serde(default)]
        contributors: BTreeMap<String, serde_json::Value>,
        icon: Option<Icon>,
    }

    let parsed: QuiltMod = serde_json::from_str(text).ok()?;
    let mod_id = clean(parsed.quilt_loader.id);
    let version = real_version(parsed.quilt_loader.version);
    let metadata = parsed.quilt_loader.metadata.unwrap_or_default();

    Some(JarManifest {
        name: clean(metadata.name),
        description: clean_description(metadata.description),
        authors: metadata
            .contributors
            .into_keys()
            .filter_map(|name| clean(Some(name)))
            .collect(),
        icon_entry: metadata.icon.and_then(Icon::path).and_then(entry_path),
        mod_id,
        version,
    })
}

#[must_use]
pub fn parse_forge(text: &str) -> Option<JarManifest> {
    #[derive(Deserialize)]
    struct ForgeManifest {
        #[serde(default)]
        mods: Vec<ForgeMod>,
        /// Some older jars put it above the mod list rather than inside it
        #[serde(rename = "logoFile")]
        logo_file: Option<String>,
    }

    #[derive(Deserialize)]
    struct ForgeMod {
        #[serde(rename = "modId")]
        mod_id: Option<String>,
        version: Option<String>,
        #[serde(rename = "displayName")]
        display_name: Option<String>,
        description: Option<String>,
        authors: Option<StringOrList>,
        credits: Option<StringOrList>,
        #[serde(rename = "logoFile")]
        logo_file: Option<String>,
    }

    let parsed: ForgeManifest = toml::from_str(text).ok()?;
    let first = parsed.mods.into_iter().next()?;

    Some(JarManifest {
        name: clean(first.display_name),
        description: clean_description(first.description),
        authors: first
            .authors
            .or(first.credits)
            .map(StringOrList::into_people)
            .unwrap_or_default(),
        icon_entry: first.logo_file.or(parsed.logo_file).and_then(entry_path),
        mod_id: clean(first.mod_id),
        version: real_version(first.version),
    })
}

#[must_use]
pub fn parse_legacy_forge(text: &str) -> Option<JarManifest> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum McModInfo {
        Bare(Vec<LegacyMod>),
        Wrapped {
            #[serde(rename = "modList")]
            mod_list: Vec<LegacyMod>,
        },
    }

    #[derive(Deserialize)]
    struct LegacyMod {
        modid: Option<String>,
        version: Option<String>,
        name: Option<String>,
        description: Option<String>,
        #[serde(rename = "authorList", default)]
        author_list: Vec<String>,
        credits: Option<String>,
        #[serde(rename = "logoFile")]
        logo_file: Option<String>,
    }

    let mods = match serde_json::from_str::<McModInfo>(text).ok()? {
        McModInfo::Bare(mods) | McModInfo::Wrapped { mod_list: mods } => mods,
    };
    let first = mods.into_iter().next()?;

    let authors: Vec<String> = first
        .author_list
        .into_iter()
        .filter_map(|name| clean(Some(name)))
        .collect();

    Some(JarManifest {
        name: clean(first.name),
        description: clean_description(first.description),
        authors: if authors.is_empty() {
            clean(first.credits).into_iter().collect()
        } else {
            authors
        },
        icon_entry: first.logo_file.and_then(entry_path),
        mod_id: clean(first.modid),
        version: real_version(first.version),
    })
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Icon {
    Path(String),
    Sizes(BTreeMap<String, String>),
}

impl Icon {
    fn path(self) -> Option<String> {
        match self {
            Self::Path(path) => Some(path),
            Self::Sizes(sizes) => sizes
                .into_iter()
                .max_by_key(|(size, _)| size.parse::<u32>().unwrap_or(0))
                .map(|(_, path)| path),
        }
    }
}

fn people(list: Vec<serde_json::Value>) -> Vec<String> {
    list.into_iter()
        .filter_map(|person| match person {
            serde_json::Value::String(name) => clean(Some(name)),
            serde_json::Value::Object(mut fields) => match fields.remove("name") {
                Some(serde_json::Value::String(name)) => clean(Some(name)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StringOrList {
    One(String),
    Many(Vec<String>),
}

impl StringOrList {
    fn into_people(self) -> Vec<String> {
        match self {
            Self::One(text) => clean(Some(text)).into_iter().collect(),
            Self::Many(list) => list
                .into_iter()
                .filter_map(|name| clean(Some(name)))
                .collect(),
        }
    }
}

fn real_version(value: Option<String>) -> Option<String> {
    clean(value).filter(|version| !version.contains("${"))
}

fn clean(value: Option<String>) -> Option<String> {
    let value = value?.trim().to_string();
    (!value.is_empty()).then_some(value)
}

fn clean_description(value: Option<String>) -> Option<String> {
    let raw = clean(value)?;

    // Collapsing whitespace only shortens so a window this wide still holds
    // words to spare and a megabyte long blurb is never copied whole
    let end = raw
        .char_indices()
        .nth(MAX_DESCRIPTION_WINDOW)
        .map_or(raw.len(), |(idx, _)| idx);

    let mut text = raw[..end].split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }

    if text.chars().count() > MAX_DESCRIPTION {
        let cut = text
            .char_indices()
            .nth(MAX_DESCRIPTION)
            .map_or(text.len(), |(idx, _)| idx);
        text.truncate(cut);
        text.push('…');
    } else if end < raw.len() {
        text.push('…');
    }

    Some(text)
}

fn entry_path(raw: String) -> Option<String> {
    let path = raw
        .trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .trim_start_matches("./")
        .to_string();

    if path.is_empty() || path.split('/').any(|part| part == "..") {
        return None;
    }

    Some(path)
}

/// Only predicates with a lower bound and no term this can't read, so a raise
/// never picks a build the predicate would turn down
fn predicate_range(predicate: &str) -> Option<VersionRange> {
    let mut range = VersionRange::default();
    for term in predicate.split_whitespace() {
        let (op, version) = ["<=", ">=", "<", ">", "~", "^"]
            .into_iter()
            .find_map(|op| Some((op, term.strip_prefix(op)?)))?;
        if version.is_empty() || version.contains(['x', 'X', '*']) {
            return None;
        }
        let version = version.to_owned();
        let mut term = VersionRange::default();
        match op {
            ">=" | ">" => {
                term.min = Some(version);
                term.min_inclusive = op == ">=";
            }
            "<=" | "<" => {
                term.max = Some(version);
                term.max_inclusive = op == "<=";
            }
            _ => {
                term.max = Some(next_breaking(&version, op == "^")?);
                term.max_inclusive = false;
                term.min = Some(version);
                term.min_inclusive = true;
            }
        }
        intersect(&mut range, term);
    }
    range.min.is_some().then_some(range)
}

/// The first version `~version` (next minor) or `^version` (next major) turns down
fn next_breaking(version: &str, caret: bool) -> Option<String> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(str::parse::<u64>);
    let major = parts.next()?.ok()?;
    if caret {
        return Some(format!("{}.0.0", major + 1));
    }
    let minor = parts.next().unwrap_or(Ok(0)).ok()?;
    Some(format!("{major}.{}.0", minor + 1))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JarDependencies {
    /// The jar's own mod ids
    pub provides: Vec<String>,
    /// Ids of the libraries nested inside it several jars often bundle the same one
    pub bundled: Vec<String>,
    pub requires: Vec<String>,
    /// Newest known version of each id in `provides` and `bundled`. Loaders
    /// keep the newest copy when a nested jar and a top-level jar share an id.
    pub versions: BTreeMap<String, String>,
    /// Lower bounds this jar and its nested jars put on other mods. Exact pins
    /// and any-of lists are left out, a newer build would not be known to meet them.
    pub minimums: Vec<(String, VersionRange)>,
}

impl JarDependencies {
    fn add_version(&mut self, id: String, version: String) {
        match self.versions.get(&id) {
            Some(known) if crate::packages::fabric_version::compare(known, &version).is_ge() => {}
            _ => {
                self.versions.insert(id, version);
            }
        }
    }

    fn absorb(&mut self, other: Self) {
        for (id, version) in other.versions {
            self.add_version(id, version);
        }
        for (id, range) in other.minimums {
            self.add_minimum(id, range);
        }
    }

    fn add_minimum(&mut self, id: String, range: VersionRange) {
        match self.minimums.iter_mut().find(|(known, _)| *known == id) {
            Some((_, known)) => intersect(known, range),
            None => self.minimums.push((id, range)),
        }
    }
}

fn intersect(known: &mut VersionRange, range: VersionRange) {
    use crate::packages::fabric_version::compare;

    if let Some(min) = range.min {
        let tighter = known.min.as_deref().is_none_or(|known_min| {
            let ordering = compare(&min, known_min);
            ordering.is_gt() || (ordering.is_eq() && !range.min_inclusive)
        });
        if tighter {
            known.min = Some(min);
            known.min_inclusive = range.min_inclusive;
        }
    }
    if let Some(max) = range.max {
        let tighter = known.max.as_deref().is_none_or(|known_max| {
            let ordering = compare(&max, known_max);
            ordering.is_lt() || (ordering.is_eq() && !range.max_inclusive)
        });
        if tighter {
            known.max = Some(max);
            known.max_inclusive = range.max_inclusive;
        }
    }
}

const NESTED_JAR_DIRS: [&str; 2] = ["META-INF/jars/", "META-INF/jarjar/"];

fn is_nested_jar(name: &str) -> bool {
    name.ends_with(".jar") && NESTED_JAR_DIRS.iter().any(|dir| name.starts_with(dir))
}

#[tracing::instrument(level = "debug", fields(jar = %jar.display()))]
pub async fn read_jar_dependencies(jar: &Path) -> JarDependencies {
    read_dependencies(jar, false).await.unwrap_or_default()
}

/// Returns no dependency proof when nested jars or unfamiliar metadata could
/// declare additional requirements or mod IDs.
pub(crate) async fn verified_jar_dependencies(jar: &Path) -> Option<JarDependencies> {
    read_dependencies(jar, true).await
}

async fn read_dependencies(jar: &Path, verify: bool) -> Option<JarDependencies> {
    const JARJAR_METADATA: &str = "META-INF/jarjar/metadata.json";
    let entries = match polyio::read_zip_file_entries(jar, |name| {
        MANIFESTS.contains(&name)
            || name == JAR_MANIFEST
            || is_nested_jar(name)
            || (verify && name == JARJAR_METADATA)
    })
    .await
    {
        Ok(entries) => entries,
        Err(err) => {
            tracing::debug!("could not read {}: {err}", jar.display());
            return None;
        }
    };

    let jar_version = entries
        .iter()
        .find(|(name, _)| name == JAR_MANIFEST)
        .and_then(|(_, bytes)| implementation_version(std::str::from_utf8(bytes).ok()?));
    let mut out = JarDependencies::default();
    for (name, bytes) in &entries {
        if name == JAR_MANIFEST {
            continue;
        }
        if is_nested_jar(name) || name == JARJAR_METADATA {
            if verify {
                return None;
            }
            let nested = nested_dependencies(bytes).await;
            out.bundled.extend(nested.provides.iter().cloned());
            out.absorb(nested);
            continue;
        }
        if verify {
            let text = std::str::from_utf8(bytes).ok()?;
            if !manifest_can_verify_dependencies(name, text) {
                return None;
            }
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            continue;
        };
        if let Some(parsed) = parse_dependencies(name, text, jar_version.as_deref()) {
            out.provides.extend(parsed.provides.iter().cloned());
            out.requires.extend(parsed.requires.iter().cloned());
            out.absorb(parsed);
        } else if verify {
            return None;
        }
    }

    out.provides.sort();
    out.provides.dedup();
    out.bundled.sort();
    out.bundled.dedup();
    out.bundled
        .retain(|id| out.provides.binary_search(id).is_err());
    out.requires.sort();
    out.requires.dedup();
    out.requires.retain(|id| {
        out.provides.binary_search(id).is_err() && out.bundled.binary_search(id).is_err()
    });
    let JarDependencies {
        provides,
        bundled,
        minimums,
        ..
    } = &mut out;
    minimums.retain(|(id, _)| {
        provides.binary_search(id).is_err() && bundled.binary_search(id).is_err()
    });
    Some(out)
}

fn manifest_can_verify_dependencies(name: &str, text: &str) -> bool {
    fn no_declared_jars(value: &serde_json::Value) -> bool {
        value
            .get("jars")
            .is_none_or(|jars| jars.as_array().is_some_and(Vec::is_empty))
    }

    match name {
        FABRIC => serde_json::from_str::<serde_json::Value>(text).is_ok_and(|value| {
            no_declared_jars(&value)
                && value.get("requires").is_none()
                && value
                    .get("depends")
                    .is_none_or(serde_json::Value::is_object)
        }),
        QUILT => serde_json::from_str::<serde_json::Value>(text).is_ok_and(|value| {
            no_declared_jars(&value)
                && value.get("quilt_loader").is_some_and(|loader| {
                    no_declared_jars(loader)
                        && ["depends", "provides"].into_iter().all(|key| {
                            loader.get(key).is_none_or(|entries| {
                                entries.as_array().is_some_and(|entries| {
                                    entries.iter().all(|entry| {
                                        // Group-qualified IDs and dependency
                                        // alternatives require more than a literal ID.
                                        quilt_id(entry)
                                            .is_some_and(|id| !id.is_empty() && !id.contains(':'))
                                            && entry.get("group").is_none()
                                            && entry
                                                .get("optional")
                                                .is_none_or(serde_json::Value::is_boolean)
                                    })
                                })
                            })
                        })
                })
        }),
        LEGACY_FORGE => false,
        _ => true,
    }
}

async fn nested_dependencies(bytes: &[u8]) -> JarDependencies {
    let jar_version = polyio::try_read_zip_entry_bytes(std::io::Cursor::new(bytes), JAR_MANIFEST)
        .await
        .ok()
        .and_then(|data| implementation_version(std::str::from_utf8(&data).ok()?));
    let mut out = JarDependencies::default();
    for wanted in MANIFESTS {
        let Ok(data) = polyio::try_read_zip_entry_bytes(std::io::Cursor::new(bytes), wanted).await
        else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&data) else {
            continue;
        };
        if let Some(parsed) = parse_dependencies(wanted, text, jar_version.as_deref()) {
            out.provides.extend(parsed.provides.iter().cloned());
            out.absorb(parsed);
        }
    }
    out
}

fn parse_dependencies(
    manifest: &str,
    text: &str,
    jar_version: Option<&str>,
) -> Option<JarDependencies> {
    let mut versions: Vec<(String, Option<String>)> = Vec::new();
    let mut minimums: Vec<(String, Option<VersionRange>)> = Vec::new();
    let (provides, requires) =
        match manifest {
            FABRIC => {
                let json: serde_json::Value = serde_json::from_str(text).ok()?;
                let provides: Vec<String> = json
                    .get("id")
                    .into_iter()
                    .chain(
                        json.get("provides")
                            .and_then(|v| v.as_array())
                            .into_iter()
                            .flatten(),
                    )
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                let version = json
                    .get("version")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                versions.extend(provides.iter().map(|id| (id.clone(), version.clone())));
                let depends = json.get("depends").and_then(|v| v.as_object());
                minimums.extend(depends.into_iter().flatten().map(|(id, predicate)| {
                    (id.clone(), predicate.as_str().and_then(predicate_range))
                }));
                let requires = depends
                    .map(|map| map.keys().cloned().collect())
                    .unwrap_or_default();
                (provides, requires)
            }
            QUILT => {
                let json: serde_json::Value = serde_json::from_str(text).ok()?;
                let loader = json.get("quilt_loader")?;
                let provides: Vec<String> = loader
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .into_iter()
                    .chain(
                        loader
                            .get("provides")
                            .and_then(|v| v.as_array())
                            .into_iter()
                            .flatten()
                            .filter_map(quilt_id),
                    )
                    .collect();
                let version = loader
                    .get("version")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                versions.extend(provides.iter().map(|id| (id.clone(), version.clone())));
                let depends: Vec<&serde_json::Value> = loader
                    .get("depends")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                    .filter(|dep| dep.get("optional").and_then(|v| v.as_bool()) != Some(true))
                    .collect();
                minimums.extend(depends.iter().filter_map(|dep| {
                    let range = dep.get("versions")?.as_str().and_then(predicate_range);
                    Some((quilt_id(dep)?, range))
                }));
                let requires = depends.into_iter().filter_map(quilt_id).collect();
                (provides, requires)
            }
            NEOFORGE | FORGE => {
                let toml: toml::Value = toml::from_str(text).ok()?;
                let mods = toml
                    .get("mods")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten();
                for m in mods.clone() {
                    if let Some(id) = m.get("modId").and_then(|v| v.as_str()) {
                        let version =
                            m.get("version")
                                .and_then(|v| v.as_str())
                                .and_then(|v| match v {
                                    JAR_VERSION_PLACEHOLDER => jar_version.map(str::to_owned),
                                    v => Some(v.to_owned()),
                                });
                        versions.push((id.to_owned(), version));
                    }
                }
                let provides = mods
                    .filter_map(|m| m.get("modId")?.as_str().map(str::to_owned))
                    .collect();
                let depends: Vec<&toml::Value> = toml
                    .get("dependencies")
                    .and_then(|v| v.as_table())
                    .into_iter()
                    .flat_map(|table| table.values())
                    .filter_map(|v| v.as_array())
                    .flatten()
                    .filter(|dep| forge_required(dep))
                    .collect();
                minimums.extend(depends.iter().filter_map(|dep| {
                    let range = dep.get("versionRange")?.as_str().and_then(maven_range);
                    Some((dep.get("modId")?.as_str()?.to_owned(), range))
                }));
                let requires = depends
                    .into_iter()
                    .filter_map(|dep| dep.get("modId")?.as_str().map(str::to_owned))
                    .collect();
                (provides, requires)
            }
            LEGACY_FORGE => {
                let json: serde_json::Value = serde_json::from_str(text).ok()?;
                let mods = json
                    .as_array()
                    .or_else(|| json.get("modList")?.as_array())?;
                for m in mods {
                    if let Some(id) = m.get("modid").and_then(|v| v.as_str()) {
                        let version = m.get("version").and_then(|v| v.as_str()).map(str::to_owned);
                        versions.push((id.to_owned(), version));
                    }
                }
                let provides = mods
                    .iter()
                    .filter_map(|m| m.get("modid")?.as_str().map(str::to_owned))
                    .collect();
                let specs: Vec<&str> = mods
                    .iter()
                    .filter_map(|m| m.get("requiredMods")?.as_array())
                    .flatten()
                    .filter_map(|v| v.as_str())
                    .collect();
                minimums.extend(specs.iter().filter_map(|spec| {
                    let (id, range) = spec.split_once('@')?;
                    Some((id.to_owned(), maven_range(range)))
                }));
                let requires = specs
                    .into_iter()
                    .map(|spec| spec.split('@').next().unwrap_or(spec).to_owned())
                    .collect();
                (provides, requires)
            }
            _ => return None,
        };

    let mut out = JarDependencies {
        provides: normalize_ids(provides),
        requires: normalize_ids(requires),
        ..JarDependencies::default()
    };
    for (id, version) in versions {
        if let (Some(id), Some(version)) = (normalize_id(&id), real_version(version)) {
            out.add_version(id, version);
        }
    }
    for (id, range) in minimums {
        if let (Some(id), Some(range)) = (normalize_id(&id), range) {
            out.add_minimum(id, range);
        }
    }
    Some(out)
}

fn implementation_version(manifest: &str) -> Option<String> {
    let mut value: Option<String> = None;
    for line in manifest.lines() {
        if line.is_empty() {
            break;
        }
        match (line.strip_prefix(' '), &mut value) {
            (Some(rest), Some(value)) => value.push_str(rest),
            (None, Some(_)) => break,
            (_, None) => {
                value = line
                    .strip_prefix("Implementation-Version:")
                    .map(str::to_owned);
            }
        }
    }
    real_version(value)
}

/// A Maven version range as Forge metadata writes it, when it has a lower bound
/// and is a single interval
fn maven_range(spec: &str) -> Option<VersionRange> {
    let spec = spec.trim();
    let inner = spec.strip_prefix(['[', '('])?;
    let (inner, max_inclusive) = match inner.strip_suffix(']') {
        Some(inner) => (inner, true),
        None => (inner.strip_suffix(')')?, false),
    };
    let (min, max) = inner.split_once(',')?;
    let (min, max) = (min.trim(), max.trim());
    if min.is_empty() || max.contains([',', '[', ']', '(', ')']) {
        return None;
    }
    Some(VersionRange {
        min: Some(min.to_owned()),
        min_inclusive: spec.starts_with('['),
        max: (!max.is_empty()).then(|| max.to_owned()),
        max_inclusive,
    })
}

fn quilt_id(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(id) => Some(id.clone()),
        other => other.get("id")?.as_str().map(str::to_owned),
    }
}

fn forge_required(dep: &toml::Value) -> bool {
    match dep.get("type").and_then(|v| v.as_str()) {
        Some(kind) => kind.eq_ignore_ascii_case("required"),
        None => dep.get("mandatory").and_then(|v| v.as_bool()) == Some(true),
    }
}

fn normalize_ids(ids: Vec<String>) -> Vec<String> {
    ids.iter().filter_map(|id| normalize_id(id)).collect()
}

fn normalize_id(id: &str) -> Option<String> {
    let id = id.trim().to_ascii_lowercase();
    (!id.is_empty() && !is_placeholder_id(&id)).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_bounds_are_intersected() {
        let mut deps = JarDependencies::default();
        deps.add_minimum("lib".into(), predicate_range(">=1 <2").unwrap());
        deps.add_minimum("lib".into(), predicate_range(">=1.5 <3").unwrap());
        deps.add_minimum("lib".into(), predicate_range(">1.5").unwrap());
        assert_eq!(
            bounds(&deps),
            [("lib", Some("1.5"), false, Some("2"), false)]
        );
    }

    #[test]
    fn predicate_terms_are_intersected() {
        let mut deps = JarDependencies::default();
        deps.add_minimum("lib".into(), predicate_range(">=2 >=1 <3 <=4").unwrap());
        assert_eq!(bounds(&deps), [("lib", Some("2"), true, Some("3"), false)]);
    }

    type Bound<'a> = (&'a str, Option<&'a str>, bool, Option<&'a str>, bool);

    fn bounds(found: &JarDependencies) -> Vec<Bound<'_>> {
        let mut found: Vec<_> = found
            .minimums
            .iter()
            .map(|(id, range)| {
                (
                    id.as_str(),
                    range.min.as_deref(),
                    range.min_inclusive,
                    range.max.as_deref(),
                    range.max_inclusive,
                )
            })
            .collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn lower_bounds_are_read_from_fabric_depends() {
        let text = r#"{
            "id": "polyplus",
            "depends": {
                "minecraft": "1.21.11",
                "fabric-api": "*",
                "fabricloader": ">=0.16.0",
                "oneconfigv1": ">=1.10.0",
                "polycompose": ">3.0.10 <4",
                "kotlin": "~1.14.1+kotlin.2.4.20",
                "caret": "^1.2.0",
                "capped_only": "<2.0",
                "pinned": "1.2.3",
                "either": [">=1.0", ">=2.0"],
                "wild": ">=1.x"
            }
        }"#;

        assert_eq!(
            bounds(&parse_dependencies(FABRIC, text, None).unwrap()),
            [
                ("caret", Some("1.2.0"), true, Some("2.0.0"), false),
                ("fabricloader", Some("0.16.0"), true, None, false),
                (
                    "kotlin",
                    Some("1.14.1+kotlin.2.4.20"),
                    true,
                    Some("1.15.0"),
                    false
                ),
                ("oneconfigv1", Some("1.10.0"), true, None, false),
                ("polycompose", Some("3.0.10"), false, Some("4"), false),
            ]
        );
    }

    #[test]
    fn every_loader_names_versions_and_lower_bounds() {
        let fabric = parse_dependencies(
            FABRIC,
            r#"{"id": "oneconfig", "version": "1.9.5", "provides": ["oneconfigv1"]}"#,
            None,
        )
        .unwrap();
        assert_eq!(fabric.versions["oneconfig"], "1.9.5");
        assert_eq!(fabric.versions["oneconfigv1"], "1.9.5");

        let quilt = parse_dependencies(
            QUILT,
            r#"{"quilt_loader": {"id": "qmod", "version": "2.0.0", "depends": [
                {"id": "lib", "versions": ">=1.4.0"},
                {"id": "opt", "versions": ">=9", "optional": true},
                "plain"
            ]}}"#,
            None,
        )
        .unwrap();
        assert_eq!(quilt.versions["qmod"], "2.0.0");
        assert_eq!(bounds(&quilt), [("lib", Some("1.4.0"), true, None, false)]);

        let forge = parse_dependencies(
            NEOFORGE,
            r#"
            [[mods]]
            modId = "fmod"
            version = "${file.jarVersion}"
            [[mods]]
            modId = "fother"
            version = "3.1.0"
            [[dependencies.fmod]]
            modId = "lib"
            type = "required"
            versionRange = "[1.2,2.0)"
            [[dependencies.fmod]]
            modId = "union"
            type = "required"
            versionRange = "[1,2),[3,)"
            [[dependencies.fmod]]
            modId = "soft"
            type = "required"
            versionRange = "1.0"
            [[dependencies.fmod]]
            modId = "extra"
            type = "optional"
            versionRange = "[5,)"
            "#,
            Some("4.2.0"),
        )
        .unwrap();
        assert_eq!(forge.versions["fmod"], "4.2.0");
        assert_eq!(forge.versions["fother"], "3.1.0");
        assert_eq!(
            bounds(&forge),
            [("lib", Some("1.2"), true, Some("2.0"), false)]
        );

        let legacy = parse_dependencies(
            LEGACY_FORGE,
            r#"[{"modid": "old", "version": "1.0", "requiredMods": ["lib@[2.1,)", "Forge", "pinned@[1.0]"]}]"#,
            None,
        )
        .unwrap();
        assert_eq!(legacy.versions["old"], "1.0");
        assert_eq!(bounds(&legacy), [("lib", Some("2.1"), true, None, false)]);
    }

    async fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = async_zip::base::write::ZipFileWriter::new(Vec::new());
        for (name, bytes) in entries {
            let entry =
                async_zip::ZipEntryBuilder::new((*name).into(), async_zip::Compression::Stored);
            writer.write_entry_whole(entry, bytes).await.unwrap();
        }
        writer.close().await.unwrap()
    }

    #[test]
    fn implementation_version_reads_the_main_section() {
        let manifest = "Manifest-Version: 1.0\r\nImplementation-Version: 21.1.0+build.\r\n 42\r\nImplementation-Title: lib\r\n\r\nName: other\r\nImplementation-Version: 9\r\n";
        assert_eq!(
            implementation_version(manifest).as_deref(),
            Some("21.1.0+build.42")
        );
        assert_eq!(
            implementation_version("Manifest-Version: 1.0\n\nName: a\nImplementation-Version: 9\n"),
            None
        );
    }

    #[tokio::test]
    async fn forge_jar_versions_come_from_the_jar_manifest() {
        let mods_toml =
            |id: &str| format!("[[mods]]\nmodId = \"{id}\"\nversion = \"${{file.jarVersion}}\"\n");
        let nested = zip(&[
            (NEOFORGE, mods_toml("lib").as_bytes()),
            (
                JAR_MANIFEST,
                b"Manifest-Version: 1.0\nImplementation-Version: 2.3.1\n",
            ),
        ])
        .await;
        let outer = zip(&[
            (NEOFORGE, mods_toml("outer").as_bytes()),
            (
                JAR_MANIFEST,
                b"Manifest-Version: 1.0\nImplementation-Version: 1.4.0\n",
            ),
            ("META-INF/jarjar/lib.jar", &nested),
        ])
        .await;

        let dir = polyio::testing::ScratchDir::new("forge_jar_version");
        polyio::create_dir_all(dir.path()).await.unwrap();
        let jar = dir.path().join("outer.jar");
        tokio::fs::write(&jar, outer).await.unwrap();

        let found = read_jar_dependencies(&jar).await;
        assert_eq!(found.versions["outer"], "1.4.0");
        assert_eq!(found.versions["lib"], "2.3.1");
    }

    #[tokio::test]
    async fn nested_jars_add_their_versions_and_lower_bounds() {
        let nested = zip(&[(
            FABRIC,
            br#"{"id": "oneconfig", "version": "1.10.0", "depends": {"polycompose": ">=3.1.0", "outer": ">=9"}}"#,
        )])
        .await;
        let outer = zip(&[
            (
                FABRIC,
                br#"{"id": "outer", "version": "1.0.0", "depends": {"oneconfig": ">=1.9.0"}}"#,
            ),
            ("META-INF/jars/oneconfig.jar", &nested),
        ])
        .await;

        let dir = polyio::testing::ScratchDir::new("nested_jar_bounds");
        polyio::create_dir_all(dir.path()).await.unwrap();
        let jar = dir.path().join("outer.jar");
        tokio::fs::write(&jar, outer).await.unwrap();

        let found = read_jar_dependencies(&jar).await;
        assert_eq!(found.versions["oneconfig"], "1.10.0");
        assert_eq!(
            bounds(&found),
            [("polycompose", Some("3.1.0"), true, None, false)]
        );
    }

    fn parse_mod_id(manifest: &str, text: &str) -> Option<String> {
        parse_mod(manifest, text).map(|parsed| parsed.id)
    }

    fn parse_mod_version(manifest: &str, text: &str) -> Option<String> {
        parse_mod(manifest, text)?.version
    }

    #[tokio::test]
    async fn a_fabric_jar_outside_standard_prefixes_is_unverified() {
        let dir = polyio::testing::ScratchDir::new("undo_external_embedded_jar");
        let jar = dir.path().join("outer.jar");
        polyio::create_dir_all(dir.path()).await.unwrap();
        let file = tokio::fs::File::create(&jar).await.unwrap();
        let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
        for (name, bytes) in [
            (
                FABRIC,
                br#"{"id":"outer", "jars":[{"file":"assets/extra.jar"}]}"#.as_slice(),
            ),
            ("assets/extra.jar", b"opaque nested jar".as_slice()),
        ] {
            let entry =
                async_zip::ZipEntryBuilder::new(name.into(), async_zip::Compression::Stored);
            writer.write_entry_whole(entry, bytes).await.unwrap();
        }
        writer.close().await.unwrap();

        assert_eq!(read_jar_dependencies(&jar).await.provides, ["outer"]);
        assert!(verified_jar_dependencies(&jar).await.is_none());
    }

    #[test]
    fn quilt_grouped_ids_and_alternatives_are_not_literal_id_proof() {
        assert!(manifest_can_verify_dependencies(
            QUILT,
            r#"{"quilt_loader":{"id":"outer","depends":[{"id":"plain","versions":"*"}]}}"#,
        ));
        for depends in [
            r#"["org.example:library"]"#,
            r#"[{"group":"org.example","id":"library"}]"#,
            r#"[["alternative-a","alternative-b"]]"#,
        ] {
            let manifest = format!(r#"{{"quilt_loader":{{"id":"outer","depends":{depends}}}}}"#);
            assert!(!manifest_can_verify_dependencies(QUILT, &manifest));
        }
    }

    #[test]
    fn every_loader_names_its_mod_id() {
        assert_eq!(
            parse_mod_id(FABRIC, r#"{"id":"argentum","name":"Argentum"}"#).as_deref(),
            Some("argentum")
        );
        assert_eq!(
            parse_mod_id(QUILT, r#"{"quilt_loader":{"id":"qsl"}}"#).as_deref(),
            Some("qsl")
        );
        assert_eq!(
            parse_mod_id(FORGE, "[[mods]]\nmodId = \"jei\"\n").as_deref(),
            Some("jei")
        );
        assert_eq!(
            parse_mod_id(LEGACY_FORGE, r#"[{"modid":"patcher"}]"#).as_deref(),
            Some("patcher")
        );
        assert_eq!(
            parse_mod_id(LEGACY_FORGE, r#"{"modList":[{"modid":"oneconfig"}]}"#).as_deref(),
            Some("oneconfig")
        );
        assert_eq!(parse_mod_id(FABRIC, r#"{"id":"  "}"#), None);

        assert_eq!(
            parse_mod_version(FABRIC, r#"{"id":"fabric-api","version":"0.141.6+1.21.11"}"#)
                .as_deref(),
            Some("0.141.6+1.21.11")
        );
        assert_eq!(
            parse_mod_version(QUILT, r#"{"quilt_loader":{"id":"qsl","version":"1.2.3"}}"#),
            None
        );
        assert_eq!(
            parse_mod_version(FABRIC, r#"{"id":"a","version":"${version}"}"#),
            None
        );
        assert_eq!(
            parse_mod_version(FORGE, "[[mods]]\nmodId = \"jei\"\nversion = \"1\"\n"),
            None
        );
        assert_eq!(
            parse_mod_id(LEGACY_FORGE, r#"[{"modid":"examplemod"}]"#),
            None
        );
        assert_eq!(
            parse_mod_id(LEGACY_FORGE, r#"[{"modid":"${modid}"}]"#),
            None
        );
    }

    #[test]
    fn fabric_reads_every_field() {
        let parsed = parse_fabric(
            r#"{
				"schemaVersion": 1,
				"id": "sodium",
				"name": "Sodium",
				"description": "A modern\n  rendering engine",
				"authors": ["JellySquid", {"name": "Someone", "contact": {}}],
				"icon": "assets/sodium/icon.png"
			}"#,
        )
        .expect("valid fabric manifest");

        assert_eq!(parsed.name.as_deref(), Some("Sodium"));
        assert_eq!(
            parsed.description.as_deref(),
            Some("A modern rendering engine"),
            "hard wrapping collapses so the card lays out its own lines"
        );
        assert_eq!(parsed.author_line(), "JellySquid, Someone");
        assert_eq!(parsed.icon_entry.as_deref(), Some("assets/sodium/icon.png"));
    }

    #[test]
    fn fabric_icon_map_takes_the_largest() {
        let parsed = parse_fabric(
            r#"{"id": "x", "icon": {"32": "small.png", "128": "big.png", "64": "mid.png"}}"#,
        )
        .expect("valid fabric manifest");

        assert_eq!(parsed.icon_entry.as_deref(), Some("big.png"));
    }

    #[test]
    fn fabric_survives_an_author_shaped_oddly() {
        let parsed = parse_fabric(r#"{"id": "x", "name": "X", "authors": [["nested"], "Real"]}"#)
            .expect("one odd author must not sink the manifest");

        assert_eq!(parsed.author_line(), "Real");
    }

    #[test]
    fn quilt_reads_contributor_names() {
        let parsed = parse_quilt(
            r#"{
				"schema_version": 1,
				"quilt_loader": {
					"id": "example",
					"metadata": {
						"name": "Example",
						"description": "Does things",
						"contributors": {"Alice": "Owner", "Bob": "Author"},
						"icon": "assets/example/icon.png"
					}
				}
			}"#,
        )
        .expect("valid quilt manifest");

        assert_eq!(parsed.name.as_deref(), Some("Example"));
        assert_eq!(parsed.author_line(), "Alice, Bob");
        assert_eq!(
            parsed.icon_entry.as_deref(),
            Some("assets/example/icon.png")
        );
    }

    #[test]
    fn quilt_keeps_the_mod_id_without_metadata() {
        let parsed = parse_quilt(
            r#"{"schema_version": 1, "quilt_loader": {"id": "example", "version": "1.2.0"}}"#,
        )
        .expect("metadata is optional in quilt");

        assert_eq!(parsed.mod_id.as_deref(), Some("example"));
        assert_eq!(parsed.version.as_deref(), Some("1.2.0"));
        assert!(parsed.is_empty());
    }

    #[test]
    fn forge_reads_the_first_mod_entry() {
        let parsed = parse_forge(
            r#"
modLoader="javafml"
loaderVersion="[47,)"
license="MIT"

[[mods]]
modId="examplemod"
version="1.0.0"
displayName="Example Mod"
authors="Someone"
logoFile="examplemod.png"
description='''
A mod that
spans lines
'''

[[dependencies.examplemod]]
modId="forge"
mandatory=true
"#,
        )
        .expect("valid forge manifest");

        assert_eq!(parsed.name.as_deref(), Some("Example Mod"));
        assert_eq!(
            parsed.description.as_deref(),
            Some("A mod that spans lines")
        );
        assert_eq!(parsed.author_line(), "Someone");
        assert_eq!(parsed.icon_entry.as_deref(), Some("examplemod.png"));
    }

    #[test]
    fn forge_falls_back_to_credits_and_a_root_logo() {
        let parsed = parse_forge(
            r#"
logoFile="logo.png"

[[mods]]
modId="x"
displayName="X"
credits="Thanks to everyone"
"#,
        )
        .expect("valid forge manifest");

        assert_eq!(parsed.author_line(), "Thanks to everyone");
        assert_eq!(parsed.icon_entry.as_deref(), Some("logo.png"));
    }

    #[test]
    fn legacy_forge_reads_both_shapes() {
        let bare = parse_legacy_forge(
			r#"[{"modid":"x","name":"X","description":"Old","authorList":["A","B"],"logoFile":"/logo.png"}]"#,
		)
		.expect("valid mcmod.info");

        assert_eq!(bare.name.as_deref(), Some("X"));
        assert_eq!(bare.author_line(), "A, B");
        assert_eq!(
            bare.icon_entry.as_deref(),
            Some("logo.png"),
            "the leading slash is jar relative not absolute"
        );

        let wrapped = parse_legacy_forge(
            r#"{"modListVersion":2,"modList":[{"modid":"y","name":"Y","authorList":["C"]}]}"#,
        )
        .expect("valid v2 mcmod.info");

        assert_eq!(wrapped.name.as_deref(), Some("Y"));
    }

    #[test]
    fn reads_mod_id_and_version_but_not_placeholders() {
        let fabric =
            parse_fabric(r#"{"id":"sodium-extra","version":"0.9.4+mc26.2"}"#).expect("fabric");
        assert_eq!(fabric.mod_id.as_deref(), Some("sodium-extra"));
        assert_eq!(fabric.version.as_deref(), Some("0.9.4+mc26.2"));

        let forge = parse_forge("[[mods]]\nmodId = \"jei\"\nversion = \"${file.jarVersion}\"\n")
            .expect("forge");
        assert_eq!(forge.mod_id.as_deref(), Some("jei"));
        assert_eq!(forge.version, None);
    }

    #[test]
    fn a_second_manifest_only_fills_gaps() {
        let mut fabric = JarManifest {
            name: Some("Fabric Name".into()),
            ..JarManifest::default()
        };
        fabric.fill_from(JarManifest {
            name: Some("Forge Name".into()),
            description: Some("From forge".into()),
            authors: vec!["Someone".into()],
            icon_entry: Some("logo.png".into()),
            ..JarManifest::default()
        });

        assert_eq!(fabric.name.as_deref(), Some("Fabric Name"));
        assert_eq!(fabric.description.as_deref(), Some("From forge"));
        assert_eq!(fabric.author_line(), "Someone");
        assert_eq!(fabric.icon_entry.as_deref(), Some("logo.png"));
    }

    #[test]
    fn traversing_icon_paths_are_refused() {
        assert_eq!(entry_path("../../etc/passwd".into()), None);
        assert_eq!(entry_path("   ".into()), None);
        assert_eq!(entry_path("./icon.png".into()).as_deref(), Some("icon.png"));
    }

    #[test]
    fn long_descriptions_are_cut_on_a_char_boundary() {
        let long = "ż".repeat(MAX_DESCRIPTION + 50);
        let cut = clean_description(Some(long)).expect("non empty");

        assert_eq!(
            cut.chars().count(),
            MAX_DESCRIPTION + 1,
            "the ellipsis is the extra one"
        );
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn garbage_is_not_a_manifest() {
        assert!(parse_fabric("not json").is_none());
        assert!(parse_forge("[[mods").is_none());
        assert!(
            parse_forge("modLoader=\"javafml\"").is_none(),
            "no mod entry to describe"
        );
    }

    #[test]
    fn fabric_dependencies_list_depends_keys() {
        let parsed = parse_dependencies(
            FABRIC,
            r#"{"id":"Sodium-Extra","provides":["extras"],"depends":{"sodium":"*","fabric-api":"*"},"recommends":{"modmenu":"*"}}"#,
            None,
        )
        .unwrap();
        assert_eq!(parsed.provides, ["sodium-extra", "extras"]);
        // `depends` is a JSON object, so its keys come back in whatever order
        // serde_json's map keeps, which depends on whether `preserve_order` is
        // enabled anywhere in the build. The caller sorts them anyway.
        let mut requires = parsed.requires;
        requires.sort();
        assert_eq!(requires, ["fabric-api", "sodium"]);
    }

    #[test]
    fn quilt_skips_optional_dependencies() {
        let parsed = parse_dependencies(
            QUILT,
            r#"{"quilt_loader":{"id":"a","depends":["b",{"id":"c"},{"id":"d","optional":true}]}}"#,
            None,
        )
        .unwrap();
        assert_eq!(parsed.provides, ["a"]);
        assert_eq!(parsed.requires, ["b", "c"]);
    }

    #[test]
    fn forge_reads_mandatory_and_typed_dependencies() {
        let parsed = parse_dependencies(
            FORGE,
            r#"
            [[mods]]
            modId = "examplemod2"

            [[dependencies.examplemod2]]
            modId = "forge"
            mandatory = true

            [[dependencies.examplemod2]]
            modId = "jei"
            mandatory = false

            [[dependencies.examplemod2]]
            modId = "cloth_config"
            type = "required"

            [[dependencies.examplemod2]]
            modId = "emi"
            type = "optional"
            "#,
            None,
        )
        .unwrap();
        assert_eq!(parsed.provides, ["examplemod2"]);
        assert_eq!(parsed.requires, ["forge", "cloth_config"]);
    }

    #[test]
    fn legacy_forge_strips_version_from_required_mods() {
        let parsed = parse_dependencies(
            LEGACY_FORGE,
            r#"[{"modid":"skyblockaddons","requiredMods":["oneconfig@[1.0,)"]}]"#,
            None,
        )
        .unwrap();
        assert_eq!(parsed.provides, ["skyblockaddons"]);
        assert_eq!(parsed.requires, ["oneconfig"]);
    }
}
