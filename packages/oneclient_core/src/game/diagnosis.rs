use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use oneclient_events::{CrashModIssue, CrashRemedy};
use oneclient_java::MissingJavaFile;

use super::log_replay::STOP_MARKER;
use super::mod_problems::{
    MAX_PROBLEMS, ModProblem, is_mod_load_line, problem_issues, problems_body, problems_in,
    problems_title, without_rejected_builds,
};

const DOCUMENT_BUDGET: usize = 96 * 1024;
const LINE_BUDGET: usize = 8 * 1024;

const EXCERPT_BEFORE: usize = 2;
const EXCERPT_AFTER: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrashDiagnosis {
    CorruptArchive {
        file: Option<String>,
    },
    OutOfMemory,
    NativeOutOfMemory,
    UnsupportedJava,
    ModLoadFailure {
        problems: Vec<ModProblem>,
    },
    ModLinkage,
    GraphicsDriver,
    NativeCrash {
        frame: Option<String>,
    },
    /// Minecraft's own shutdown watchdog gave up waiting for the game to close
    /// and turned a slow shutdown into a crash report
    ShutdownTimeout,
    UnknownJvmOption {
        option: String,
        experimental: bool,
    },
}

impl CrashDiagnosis {
    #[must_use]
    pub fn title(&self) -> String {
        match self {
            Self::CorruptArchive { .. } => "A damaged file crashed the game".to_string(),
            Self::OutOfMemory => "Minecraft ran out of memory".to_string(),
            Self::NativeOutOfMemory => "Your PC ran out of memory".to_string(),
            Self::UnsupportedJava => "This Java version cannot run the game".to_string(),
            Self::ModLoadFailure { problems } => problems_title(problems),
            Self::ModLinkage => "A mod does not fit this version of Minecraft".to_string(),
            Self::GraphicsDriver => "The game could not start graphics".to_string(),
            Self::NativeCrash { frame: Some(frame) } => format!("{frame} crashed the game"),
            Self::NativeCrash { frame: None } => "The game crashed outside Java".to_string(),
            Self::ShutdownTimeout => "The game took too long to close".to_string(),
            Self::UnknownJvmOption { option, .. } => {
                format!("Java does not accept the {option} flag")
            }
        }
    }

    #[must_use]
    pub fn body(&self) -> String {
        match self {
            Self::CorruptArchive { file: Some(file) } => format!(
                "The game could not read {file} - the file is damaged. \
                 Verifying will re-download anything that does not match."
            ),
            Self::CorruptArchive { file: None } => "The game could not read one of its \
                 library or mod files - it is damaged. Verifying will re-download \
                 anything that does not match."
                .to_string(),
            Self::OutOfMemory => "The game asked for more memory than it was allowed. \
                 Raising the memory allocation usually fixes this, and so does running \
                 fewer mods."
                .to_string(),
            Self::NativeOutOfMemory => "Your computer had no memory left for the game. Close \
                 other programs, or lower the memory allocation if it is more than half your RAM."
                .to_string(),
            Self::UnsupportedJava => "The game was built for a different Java version than \
                 the one it launched with. Switching this cluster to the Java version it \
                 expects will fix it."
                .to_string(),
            Self::ModLoadFailure { problems } if !problems.is_empty() => problems_body(problems),
            Self::ModLoadFailure { .. } => "The mod loader refused to start. Usually one of your \
                 mods was built for a different Minecraft version, or it needs another mod that \
                 is not installed."
                .to_string(),
            Self::ModLinkage => "A mod called into code that this version of Minecraft does \
                 not have. That normally means the mod was built for another version, or two \
                 of your mods disagree about one."
                .to_string(),
            Self::GraphicsDriver => "The game could not create a graphics context. This is \
                 almost always an out-of-date or missing graphics driver rather than \
                 anything in the launcher."
                .to_string(),
            Self::NativeCrash { frame: Some(frame) } => format!(
                "The game died inside {frame}, not in Minecraft or a mod, so nothing \
                 recorded a stack trace. A graphics driver named here usually means the \
                 driver is out of date - and a rendering mod that does not match the \
                 version it was built against pushes the driver into the same failure."
            ),
            Self::NativeCrash { frame: None } => "The game died inside native code rather \
                 than in Minecraft or a mod, so nothing recorded a stack trace. This is \
                 almost always a graphics driver, an overlay hooked into the game, or a \
                 rendering mod that does not match the version it was built against."
                .to_string(),
            Self::ShutdownTimeout => "Minecraft was still shutting down when its own watchdog \
                 stopped waiting, so it closed itself and wrote a crash report. Nothing is \
                 damaged. A large mod set is the usual reason a shutdown runs this long."
                .to_string(),
            Self::UnknownJvmOption {
                option,
                experimental: true,
            } => format!(
                "{option} is an experimental flag, so Java only accepts it after \
                 -XX:+UnlockExperimentalVMOptions. Add that flag before it in JVM Arguments in \
                 the cluster's settings or the global Minecraft settings, or remove {option}."
            ),
            Self::UnknownJvmOption { option, .. } if is_heap_flag(option) => format!(
                "Java refused to start because the {option} size is not valid. Check Memory in \
                 the cluster's settings or the global Minecraft settings, and remove or fix \
                 {option} in JVM Arguments there."
            ),
            Self::UnknownJvmOption { option, .. } => format!(
                "Java refused to start because it does not accept the {option} flag. It may be \
                 written wrong, or the Java version this cluster uses may not support it. Remove \
                 or fix it in JVM Arguments in the cluster's settings or the global Minecraft \
                 settings, or pick a newer Java version for this cluster."
            ),
        }
    }

    #[must_use]
    pub fn remedy(&self) -> Option<CrashRemedy> {
        match self {
            Self::CorruptArchive { .. } => Some(CrashRemedy::VerifyFiles),
            Self::OutOfMemory | Self::NativeOutOfMemory => Some(CrashRemedy::RaiseMemory),
            Self::UnsupportedJava => Some(CrashRemedy::OpenJavaSettings),
            Self::ModLoadFailure { .. } | Self::ModLinkage | Self::NativeCrash { .. } => {
                Some(CrashRemedy::OpenMods)
            }
            // Verifying re-downloads the game and fixes nothing here
            Self::GraphicsDriver | Self::ShutdownTimeout | Self::UnknownJvmOption { .. } => None,
        }
    }

    #[must_use]
    pub fn is_fatal(&self) -> bool {
        matches!(self, Self::ModLoadFailure { .. })
    }

    #[must_use]
    pub fn leaves_game_broken(&self) -> bool {
        matches!(self, Self::OutOfMemory | Self::NativeOutOfMemory)
    }

    #[must_use]
    pub fn mod_issues(&self) -> Vec<CrashModIssue> {
        match self {
            Self::ModLoadFailure { problems } => problem_issues(problems),
            _ => Vec::new(),
        }
    }
}

const BROKEN_CLASS_EXCEPTION: &str = "java.lang.ArrayIndexOutOfBoundsException";
const CLASS_READER: &str = "org.objectweb.asm.ClassReader.";
const CLASS_READER_INIT: &str = "org.objectweb.asm.ClassReader.<init>";

const RAW_CLASS_TRANSFORMS: [&str; 4] = [
    "net.fabricmc.loader.impl.transformer.FabricTransformer.transform",
    "org.quiltmc.loader.impl.transformer.QuiltTransformer.transform",
    "cpw.mods.modlauncher.ClassTransformer.transform",
    "net.neoforged.fml.classloading.transformation.ClassTransformer.transform",
];

const CORRUPT_ARCHIVE_MARKERS: [&str; 7] = [
    "java.util.zip.ZipException",
    "java.util.zip.ZipError",
    "Invalid or corrupt jarfile",
    "zip END header not found",
    "java.lang.ClassFormatError",
    "Invalid signature file digest",
    "Incompatible magic value",
];

const OUT_OF_MEMORY_MARKERS: [&str; 1] = ["java.lang.OutOfMemoryError"];

const NATIVE_OUT_OF_MEMORY_MARKERS: [&str; 3] = [
    "Could not reserve enough space for",
    "There is insufficient memory for the Java Runtime Environment",
    "Native memory allocation (",
];

const UNSUPPORTED_JAVA_MARKERS: [&str; 3] = [
    "java.lang.UnsupportedClassVersionError",
    "has been compiled by a more recent version of the Java Runtime",
    "Unsupported major.minor version",
];

const MOD_LINKAGE_MARKERS: [&str; 3] = [
    "java.lang.NoSuchMethodError",
    "java.lang.NoSuchFieldError",
    "java.lang.AbstractMethodError",
];

const NATIVE_CRASH_MARKERS: [&str; 5] = [
    "EXCEPTION_ACCESS_VIOLATION",
    "EXCEPTION_ILLEGAL_INSTRUCTION",
    "SIGSEGV",
    "SIGBUS",
    "SIGILL",
];

const PROBLEMATIC_FRAME_MARKER: &str = "Problematic frame:";

/// The watchdog writes both of these into the report it saves
const SHUTDOWN_WATCHDOG_MARKERS: [&str; 2] =
    ["ClientShutdownWatchdog", "Client watchdog shutdown details"];

const GRAPHICS_MARKERS: [&str; 3] = [
    "org.lwjgl.LWJGLException: Pixel format not accelerated",
    "Failed to create window",
    "GLFW error 65542",
];

#[must_use]
pub fn diagnose(line: &str) -> Option<CrashDiagnosis> {
    let hit = |markers: &[&str]| markers.iter().any(|marker| line.contains(marker));

    if hit(&CORRUPT_ARCHIVE_MARKERS) {
        return Some(CrashDiagnosis::CorruptArchive { file: jar_in(line) });
    }

    // After damage: a watchdog report carries a full thread dump, and a damaged
    // jar named anywhere in it is still the thing to fix
    if hit(&SHUTDOWN_WATCHDOG_MARKERS) {
        return Some(CrashDiagnosis::ShutdownTimeout);
    }

    if hit(&NATIVE_OUT_OF_MEMORY_MARKERS) {
        return Some(CrashDiagnosis::NativeOutOfMemory);
    }

    if hit(&OUT_OF_MEMORY_MARKERS) {
        return Some(CrashDiagnosis::OutOfMemory);
    }

    if hit(&UNSUPPORTED_JAVA_MARKERS) {
        return Some(CrashDiagnosis::UnsupportedJava);
    }

    if is_mod_load_line(line) {
        return Some(CrashDiagnosis::ModLoadFailure {
            problems: problems_in(line),
        });
    }

    if hit(&MOD_LINKAGE_MARKERS) {
        return Some(CrashDiagnosis::ModLinkage);
    }

    if hit(&GRAPHICS_MARKERS) {
        return Some(CrashDiagnosis::GraphicsDriver);
    }

    if hit(&NATIVE_CRASH_MARKERS) {
        return Some(CrashDiagnosis::NativeCrash { frame: None });
    }

    None
}

fn is_heap_flag(option: &str) -> bool {
    ["-Xmx", "-Xms", "MaxHeapSize", "InitialHeapSize"].contains(&option)
}

pub(crate) fn unknown_jvm_option(line: &str) -> Option<(String, bool)> {
    let line = line.trim();
    if let Some(option) = line.strip_prefix("Unrecognized option: ") {
        let name = option.split('=').next().unwrap_or(option).trim();
        return (name.starts_with('-')
            && !name.contains(|c: char| c.is_whitespace() || c == '/' || c == '\\'))
        .then(|| (name.to_string(), false));
    }

    if let Some(value) = [
        "Invalid maximum heap size: ",
        "Invalid initial heap size: ",
        "Invalid thread stack size: ",
    ]
    .into_iter()
    .find_map(|label| line.strip_prefix(label))
    {
        if let Some(option) = value.strip_prefix("-XX:") {
            let name = option.split('=').next().unwrap_or(option);
            return is_vm_option_name(name).then(|| (name.to_string(), false));
        }
        return ["-Xmx", "-Xms", "-Xss"]
            .into_iter()
            .find(|flag| value.starts_with(flag))
            .map(|flag| (flag.to_string(), false));
    }

    let experimental = line.starts_with("Error: VM option")
        && line.contains("is experimental and must be enabled via");

    let name = [
        "Unrecognized VM option",
        "Improperly specified VM option",
        "Unexpected +/- setting in VM option",
        "Missing +/- setting for VM option",
    ]
    .into_iter()
    .find(|label| line.starts_with(label))
    .and_then(|label| quoted_after(line, label))
    .or_else(|| {
        experimental
            .then(|| quoted_after(line, "VM option"))
            .flatten()
    })?;
    let name = name.split('=').next().unwrap_or(name);
    let name = name.strip_prefix(['+', '-']).unwrap_or(name);

    is_vm_option_name(name).then(|| (name.to_string(), experimental))
}

fn is_vm_option_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

const JDK_LIBRARIES: &[&str] = &[
    "awt",
    "dcpr",
    "fontmanager",
    "freetype",
    "jawt",
    "jpeg",
    "jsound",
    "jsoundalsa",
    "jsoundds",
    "kcms",
    "lcms",
    "management",
    "mlib_image",
    "net",
    "nio",
    "osx",
    "osxapp",
    "osxui",
    "prefs",
    "sunmscapi",
    "t2k",
    "zip",
];

#[must_use]
pub fn missing_java_file(line: &str) -> Option<MissingJavaFile> {
    missing_library(line).or_else(|| {
        file_in_java_dir(file_not_found(line)?).map(|path| MissingJavaFile::File(path.into()))
    })
}

fn file_not_found(line: &str) -> Option<&str> {
    let (_, tail) = line.split_once("java.io.FileNotFoundException: ")?;
    let mut path = tail
        .split(" [in thread ")
        .next()
        .unwrap_or(tail)
        .trim()
        .trim_end_matches(']')
        .trim_end();
    if let Some((head, reason)) = path.rsplit_once(" (")
        && reason.ends_with(')')
        && !reason.contains(['/', '\\'])
    {
        path = head;
    }
    (!path.is_empty()).then_some(path)
}

/// The part before the java dir can hold a user name the log's encoding garbled
fn file_in_java_dir(path: &str) -> Option<&str> {
    const JAVA_DIR: &str = "/metadata/java/";
    let start = path
        .replace('\\', "/")
        .to_ascii_lowercase()
        .rfind(JAVA_DIR)?;
    Some(&path[start + JAVA_DIR.len()..]).filter(|rest| !rest.is_empty())
}

fn missing_library(line: &str) -> Option<MissingJavaFile> {
    let (_, tail) = line.split_once("UnsatisfiedLinkError: no ")?;
    let (library, rest) = tail.split_once(" in ")?;
    let bundled = rest.starts_with("system library path: ")
        || (rest.starts_with("java.library.path") && JDK_LIBRARIES.contains(&library));
    let valid = !library.is_empty()
        && library
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    (bundled && valid).then(|| MissingJavaFile::Library(library.to_string()))
}

#[must_use]
pub fn native_frame(line: &str) -> Option<String> {
    let frame = line.trim_start_matches('#').trim();

    if let Some(open) = frame.find('[') {
        let inside = frame[open + 1..].split(']').next().unwrap_or_default();
        let name = inside.split('+').next().unwrap_or(inside).trim();

        return (!name.is_empty()).then(|| name.to_string());
    }

    frame
        .split_whitespace()
        .find(|token| token.len() > 3 && token.contains('.'))
        .map(ToString::to_string)
}

fn jar_in(line: &str) -> Option<String> {
    if let Some(path) = line
        .split('[')
        .skip(1)
        .filter_map(|rest| rest.split_once(']').map(|(inside, _)| inside))
        .find(|inside| inside.trim().ends_with(".jar"))
    {
        return file_name_of(path.trim());
    }

    let token = line
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .find(|token| token.trim_end_matches(['.', ',', ':']).ends_with(".jar"))?;

    file_name_of(token.trim_end_matches(['.', ',', ':']))
}

/// Vanilla catches a zip error on a pack, logs this line before it and skips
/// the pack, so the game keeps running and the error is not the crash cause
const PACK_OPEN_FAILURE: &str = "Failed to open pack ";
const PACK_FAILURE_LOOKBACK: usize = 2;

fn file_name_of(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();

    (!name.is_empty()).then_some(name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MissingTarget {
    Mod(String),
    Class(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingDependency {
    pub requester: Option<String>,
    pub missing: MissingTarget,
    pub frames: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogFindings {
    pub sure: Vec<MissingDependency>,
    pub classes: Vec<MissingDependency>,
}

const MISSING_DEPENDENCY_MARKERS: [&str; 5] = [
    "which is missing",
    "Requested by",
    "MissingModsException",
    "requires mods [",
    "NoClassDefFoundError",
];

const MAX_MISSING: usize = 32;
const MAX_FRAMES: usize = 24;
const CRASH_WINDOW: usize = 400;

const IGNORED_FRAME_PREFIXES: [&str; 24] = [
    "java.",
    "javax.",
    "jdk.",
    "sun.",
    "com.sun.",
    "net.minecraft.",
    "net.minecraftforge.",
    "net.neoforged.",
    "net.fabricmc.",
    "org.quiltmc.",
    "org.spongepowered.",
    "cpw.mods.",
    "com.mojang.",
    "org.objectweb.",
    "kotlin.",
    "scala.",
    "org.lwjgl.",
    "io.netty.",
    "com.google.",
    "org.apache.",
    "it.unimi.",
    "oshi.",
    "org.slf4j.",
    "paulscode.",
];

#[must_use]
pub fn missing_dependencies(line: &str) -> Vec<MissingDependency> {
    if !MISSING_DEPENDENCY_MARKERS
        .iter()
        .any(|marker| line.contains(marker))
    {
        return Vec::new();
    }

    fabric_missing(line)
        .or_else(|| forge_missing(line))
        .map(|found| vec![found])
        .or_else(|| legacy_forge_missing(line))
        .or_else(|| missing_class(line).map(|found| vec![found]))
        .unwrap_or_default()
}

fn fabric_missing(line: &str) -> Option<MissingDependency> {
    let end = line.find(", which is missing")?;
    let head = &line[..end];
    let after_mod = &head[head.find("Mod '")?..];
    // Fabric words optional dependencies as recommends or suggests and only
    // warns about them
    if !after_mod.contains(" requires ") {
        return None;
    }
    let requester = parenthesised(&after_mod[after_mod.find("' (")?..])?;
    let target = head.rsplit(" of ").next()?.trim();
    let missing = if target.ends_with(')') {
        let open = target.rfind('(')?;
        &target[open + 1..target.len() - 1]
    } else {
        target.rsplit(' ').next()?
    };
    Some(MissingDependency {
        requester: Some(mod_id(requester)?),
        missing: MissingTarget::Mod(mod_id(missing)?),
        frames: Vec::new(),
    })
}

fn forge_missing(line: &str) -> Option<MissingDependency> {
    if !line.contains("Requested by") {
        return None;
    }
    if line.contains("Actual version") && !line.contains("MISSING") {
        return None;
    }
    let missing = quoted_after(line, "Mod ID:")?;
    let requester = quoted_after(line, "Requested by:")?;
    Some(MissingDependency {
        requester: Some(mod_id(requester)?),
        missing: MissingTarget::Mod(mod_id(missing)?),
        frames: Vec::new(),
    })
}

fn legacy_forge_missing(line: &str) -> Option<Vec<MissingDependency>> {
    let (after, list_start) = if let Some(at) = line.find("MissingModsException") {
        let after = &line[at..];
        (&after[after.find("Mod ")? + "Mod ".len()..], "requires [")
    } else {
        let after = &line[line.find("The mod ")? + "The mod ".len()..];
        (after, "requires mods [")
    };
    let requester = after.split_whitespace().next()?;
    let list = &after[after.find(list_start)? + list_start.len()..];
    let list = list.trim_end();
    let list = list
        .strip_suffix("] to be available")
        .or_else(|| list.strip_suffix(']'))
        .unwrap_or(list);
    let found: Vec<MissingDependency> = list
        .split(", ")
        .filter_map(|spec| mod_id(spec.split('@').next().unwrap_or(spec)))
        .map(|missing| MissingDependency {
            requester: mod_id(requester),
            missing: MissingTarget::Mod(missing),
            frames: Vec::new(),
        })
        .collect();
    (!found.is_empty()).then_some(found)
}

fn missing_class(line: &str) -> Option<MissingDependency> {
    let marker = "NoClassDefFoundError:";
    let after = &line[line.find(marker)? + marker.len()..];
    let class = after.split_whitespace().next()?.replace('.', "/");
    (!class.is_empty() && !class.starts_with("java/")).then_some(MissingDependency {
        requester: None,
        missing: MissingTarget::Class(class),
        frames: Vec::new(),
    })
}

fn frame_class(line: &str) -> Option<String> {
    let frame = line.trim_start().strip_prefix("at ")?;
    let call = frame.split('(').next()?.trim();
    let call = call.rsplit('/').next()?;
    let (class, _) = call.rsplit_once('.')?;
    let ours = class.contains('.')
        && !IGNORED_FRAME_PREFIXES
            .iter()
            .any(|prefix| class.starts_with(prefix));
    ours.then(|| class.replace('.', "/"))
}

fn frame_call(line: &str) -> Option<&str> {
    let frame = line.trim_start().strip_prefix("at ")?;
    frame.split('(').next()?.trim().rsplit('/').next()
}

fn continues_trace(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("at ")
        || line.starts_with("...")
        || line.starts_with("Caused by:")
        || line.starts_with("Suppressed:")
}

#[derive(Default)]
struct MissingScan {
    lines: usize,
    sure: Vec<MissingDependency>,
    classes: Vec<(usize, MissingDependency)>,
    tracing: Option<usize>,
}

impl MissingScan {
    fn observe(&mut self, line: &str) {
        self.lines += 1;

        if let Some(index) = self.tracing {
            if let Some(class) = frame_class(line) {
                let frames = &mut self.classes[index].1.frames;
                if frames.len() < MAX_FRAMES && !frames.contains(&class) {
                    frames.push(class);
                }
                return;
            }
            if !continues_trace(line) {
                self.tracing = None;
            }
        }

        for found in missing_dependencies(line) {
            match &found.missing {
                MissingTarget::Mod(_) => {
                    if self.sure.len() < MAX_MISSING && !self.sure.contains(&found) {
                        self.sure.push(found);
                    }
                }
                MissingTarget::Class(_) => {
                    if let Some(index) = self
                        .classes
                        .iter()
                        .position(|(_, seen)| seen.missing == found.missing)
                    {
                        self.classes[index].0 = self.lines;
                        self.tracing = Some(index);
                    } else if self.classes.len() < MAX_MISSING {
                        self.classes.push((self.lines, found));
                        self.tracing = Some(self.classes.len() - 1);
                    }
                }
            }
        }
    }

    fn finish(&mut self, window: Option<usize>) -> LogFindings {
        let floor = window.map_or(0, |window| self.lines.saturating_sub(window));
        self.tracing = None;
        LogFindings {
            sure: std::mem::take(&mut self.sure),
            classes: std::mem::take(&mut self.classes)
                .into_iter()
                .filter(|(line, _)| *line > floor)
                .map(|(_, found)| found)
                .collect(),
        }
    }
}

pub(crate) async fn crash_report_findings(game_dir: &Path, since: SystemTime) -> LogFindings {
    let Ok(mut entries) = tokio::fs::read_dir(game_dir.join("crash-reports")).await else {
        return LogFindings::default();
    };

    let mut newest: Option<(SystemTime, std::path::PathBuf)> = None;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "txt") {
            continue;
        }
        let Ok(modified) = entry.metadata().await.and_then(|meta| meta.modified()) else {
            continue;
        };
        if modified >= since && newest.as_ref().is_none_or(|(time, _)| modified > *time) {
            newest = Some((modified, path));
        }
    }

    let Some((_, path)) = newest else {
        return LogFindings::default();
    };
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return LogFindings::default();
    };
    let text = String::from_utf8_lossy(&bytes);

    let mut scan = MissingScan::default();
    for line in text.lines() {
        scan.observe(line);
    }
    scan.finish(None)
}

fn parenthesised(text: &str) -> Option<&str> {
    let open = text.find('(')?;
    let close = open + text[open..].find(')')?;
    Some(&text[open + 1..close])
}

fn quoted_after<'a>(line: &'a str, label: &str) -> Option<&'a str> {
    let after = &line[line.find(label)? + label.len()..];
    let rest = &after[after.find('\'')? + 1..];
    Some(&rest[..rest.find('\'')?])
}

fn mod_id(raw: &str) -> Option<String> {
    let id = raw
        .trim()
        .trim_start_matches("mod ")
        .trim_matches(['\'', '"'])
        .trim()
        .to_ascii_lowercase();
    let valid = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    valid.then_some(id)
}

const CRASH_REPORT_MARKERS: [&str; 2] = [
    "---- Minecraft Crash Report ----",
    "# A fatal error has been detected by the Java Runtime Environment",
];

const SUSPECT_MARKER: &str = "Suspected Mods:";
const SUSPECT_NOTHING: [&str; 3] = ["unknown", "none", "n/a"];
/// The game and its loader sit in almost every stack, and neither can be removed
/// from the mods folder, so naming them points the player nowhere
const SUSPECT_IGNORED: [&str; 5] = [
    "minecraft",
    "fabricloader",
    "quilt_loader",
    "forge",
    "neoforge",
];
const MAX_SUSPECTS: usize = 6;

#[must_use]
pub fn suspected_mods(line: &str) -> Option<Vec<String>> {
    let (_, listed) = line.split_once(SUSPECT_MARKER)?;

    let mods: Vec<String> = listed
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .filter(|entry| !SUSPECT_NOTHING.contains(&entry.to_ascii_lowercase().as_str()))
        .filter(|entry| !suspect_id(entry).is_some_and(|id| SUSPECT_IGNORED.contains(&id.as_str())))
        .take(MAX_SUSPECTS)
        .map(ToString::to_string)
        .collect();

    (!mods.is_empty()).then_some(mods)
}

const MIXIN_FAILURE_MARKERS: [&str; 12] = [
    "Critical injection failure",
    "InjectionError",
    "InvalidInjectionException",
    "InvalidMixinException",
    "InvalidAccessorException",
    "MixinApplyError",
    "MixinPrepareError",
    "MixinTransformerError",
    "Mixin apply for mod",
    "Mixin prepare for mod",
    "Mixin apply failed",
    "FAILED during",
];
const MIXIN_MOD_LABELS: [&str; 2] = ["from mod ", "for mod "];

#[must_use]
pub fn mixin_culprit(line: &str) -> Option<String> {
    let line = line.trim_end_matches(['\r', '\n']);
    if !MIXIN_FAILURE_MARKERS
        .iter()
        .any(|marker| line.contains(marker))
    {
        return None;
    }

    let after = MIXIN_MOD_LABELS
        .iter()
        .filter_map(|label| line.find(label).map(|at| at + label.len()))
        .min()
        .map(|at| line[at..].trim_start_matches('['))?;
    let token = after
        .split(|c: char| c.is_whitespace() || matches!(c, ']' | ')' | ',' | ';' | ':' | '!'))
        .next()?;
    let token = token.split("->").next()?.trim_end_matches('.');

    mod_id(token)
}

fn listed_name(line: &str, id: &str) -> Option<String> {
    let line = line.trim_end_matches(['\r', '\n']).trim();

    if let Some(rest) = line
        .strip_prefix(id)
        .and_then(|rest| rest.strip_prefix(": "))
    {
        let name = rest.rsplit_once(' ').map_or(rest, |(name, _)| name).trim();
        return (!name.is_empty()).then(|| name.to_string());
    }

    let cells: Vec<&str> = line.split('|').map(str::trim).collect();
    let at = cells.iter().skip(1).position(|cell| *cell == id)? + 1;
    let name = cells[at - 1];
    (!name.is_empty() && !name.ends_with(".jar")).then(|| name.to_string())
}

fn suspect_id(entry: &str) -> Option<String> {
    let (_, id) = entry.rsplit_once('(')?;

    Some(id.trim_end_matches(')').trim().to_ascii_lowercase())
}

fn clamp_line(line: &str) -> String {
    if line.len() <= LINE_BUDGET {
        return line.to_string();
    }

    let mut end = LINE_BUDGET;
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }

    line[..end].to_string()
}

#[derive(Default)]
struct Watched {
    crash_report: bool,
    report_cause: bool,
    pending_frame: bool,
    class_read: Option<bool>,
    suspects: Vec<String>,
    culprits: Vec<(String, Option<String>)>,
    problems: Vec<ModProblem>,
    diagnosis: Option<CrashDiagnosis>,
    load_failed: bool,
    excerpt: Option<Vec<String>>,
    pending_after: usize,
    lines: VecDeque<String>,
    bytes: usize,
    missing_java_file: Option<MissingJavaFile>,
    stopped: bool,
}

impl Watched {
    fn note_crash_report(&mut self, line: &str) {
        if self.crash_report {
            return;
        }

        if CRASH_REPORT_MARKERS
            .iter()
            .any(|marker| line.contains(marker))
        {
            tracing::warn!("the game wrote a crash report");
            self.crash_report = true;
        }
    }

    fn buffer(&mut self, line: &str) {
        let kept = clamp_line(line);
        self.bytes += kept.len() + 1;
        self.lines.push_back(kept);

        while self.bytes > DOCUMENT_BUDGET && self.lines.len() > 1 {
            match self.lines.pop_front() {
                Some(dropped) => self.bytes -= dropped.len() + 1,
                None => break,
            }
        }
    }

    fn extend_excerpt(&mut self, line: &str) {
        if self.pending_after == 0 {
            return;
        }

        self.pending_after -= 1;

        if let Some(excerpt) = self.excerpt.as_mut() {
            excerpt.push(clamp_line(line));
        }
    }

    fn capture_suspects(&mut self, line: &str) {
        if !self.suspects.is_empty() {
            return;
        }

        if let Some(suspects) = suspected_mods(line) {
            tracing::warn!(?suspects, "the crash report named suspected mods");
            self.suspects = suspects;
        }
    }

    fn capture_culprits(&mut self, line: &str) {
        if !self.crash_report {
            return;
        }

        if let Some(id) = mixin_culprit(line) {
            if self.culprits.len() < MAX_SUSPECTS
                && !self.culprits.iter().any(|(known, _)| *known == id)
            {
                tracing::warn!(%id, "mixin named the mod whose mixin failed");
                self.culprits.push((id, None));
            }
            return;
        }

        for (id, name) in &mut self.culprits {
            if name.is_none() {
                *name = listed_name(line, id);
            }
        }
    }

    fn suspects(&self) -> Vec<String> {
        if self.culprits.is_empty() {
            return self.suspects.clone();
        }

        self.culprits
            .iter()
            .map(|(id, name)| match name {
                Some(name) => format!("{name} ({id})"),
                None => id.clone(),
            })
            .collect()
    }

    fn capture_problems(&mut self, line: &str) {
        let found = problems_in(line);
        if found.is_empty() {
            return;
        }

        if self
            .diagnosis
            .as_ref()
            .is_some_and(|diagnosis| !matches!(diagnosis, CrashDiagnosis::ModLoadFailure { .. }))
        {
            tracing::warn!(
                earlier = ?self.diagnosis,
                "a named mod problem outranks the earlier crash cause"
            );
            self.anchor(
                CrashDiagnosis::ModLoadFailure {
                    problems: Vec::new(),
                },
                line,
            );
        }

        for found in found {
            if self.problems.len() >= MAX_PROBLEMS {
                return;
            }

            if self.problems.iter().any(|known| known.same_as(&found)) {
                continue;
            }

            tracing::warn!(?found, "the mod loader named a mod problem");
            self.problems.push(found);
        }
    }

    fn take_diagnosis(&mut self) -> Option<CrashDiagnosis> {
        let mut diagnosis = self.diagnosis.take()?;

        if let CrashDiagnosis::ModLoadFailure { problems } = &mut diagnosis {
            *problems = without_rejected_builds(std::mem::take(&mut self.problems));
        }

        Some(diagnosis)
    }

    fn resolve_native_frame(&mut self, line: &str) {
        if std::mem::take(&mut self.pending_frame)
            && let Some(frame) = native_frame(line)
            && let Some(CrashDiagnosis::NativeCrash { frame: slot }) = self.diagnosis.as_mut()
            && slot.is_none()
        {
            tracing::warn!(%frame, "the crash names the native frame that failed");
            *slot = Some(frame);
        }

        if self.crash_report && line.contains(PROBLEMATIC_FRAME_MARKER) {
            self.pending_frame = true;
        }
    }

    fn document(&self) -> String {
        self.lines.iter().cloned().collect::<Vec<String>>().join(
            "
",
        )
    }

    fn excerpt(&self) -> Vec<String> {
        self.excerpt.clone().unwrap_or_else(|| {
            self.lines
                .iter()
                .rev()
                .take(EXCERPT_AFTER)
                .rev()
                .cloned()
                .collect()
        })
    }

    fn read_broken_class(&mut self, line: &str) -> bool {
        let Some(call) = frame_call(line) else {
            self.class_read = line.contains(BROKEN_CLASS_EXCEPTION).then_some(false);
            return false;
        };
        if self.class_read.is_none() {
            return false;
        }
        if call.starts_with(CLASS_READER) {
            self.class_read = Some(call == CLASS_READER_INIT);
            return false;
        }

        self.class_read.take() == Some(true) && RAW_CLASS_TRANSFORMS.contains(&call)
    }

    fn capture_diagnosis(&mut self, raw: &str, line: &str) {
        let broken_class = self.read_broken_class(line);
        let Some(diagnosis) = unknown_jvm_option(raw)
            .map(|(option, experimental)| CrashDiagnosis::UnknownJvmOption {
                option: oneclient_cluster::logs::censor(&option).into_owned(),
                experimental,
            })
            .or_else(|| diagnose(line))
            .or_else(|| broken_class.then_some(CrashDiagnosis::CorruptArchive { file: None }))
        else {
            return;
        };
        if matches!(diagnosis, CrashDiagnosis::CorruptArchive { .. }) && self.after_skipped_pack() {
            return;
        }
        self.load_failed |= diagnosis.is_fatal();

        let damage_behind_load_failure = self.problems.is_empty()
            && matches!(diagnosis, CrashDiagnosis::CorruptArchive { .. })
            && matches!(self.diagnosis, Some(CrashDiagnosis::ModLoadFailure { .. }));

        if !damage_behind_load_failure
            && matches!(
                self.diagnosis,
                Some(
                    CrashDiagnosis::ModLoadFailure { .. }
                        | CrashDiagnosis::OutOfMemory
                        | CrashDiagnosis::NativeOutOfMemory
                )
            )
        {
            return;
        }

        let replaces = self.diagnosis.is_none()
            || damage_behind_load_failure
            || diagnosis.leaves_game_broken()
            || (self.crash_report && !self.report_cause);
        if !replaces {
            return;
        }
        self.report_cause |= self.crash_report;

        tracing::warn!(?diagnosis, "recognised a crash cause in the game log");

        self.anchor(diagnosis, line);
    }

    fn after_skipped_pack(&self) -> bool {
        self.lines
            .iter()
            .rev()
            .skip(1)
            .take(PACK_FAILURE_LOOKBACK)
            .any(|earlier| earlier.contains(PACK_OPEN_FAILURE))
    }

    fn anchor(&mut self, diagnosis: CrashDiagnosis, line: &str) {
        let mut excerpt: Vec<String> = self
            .lines
            .iter()
            .rev()
            .skip(1)
            .take(EXCERPT_BEFORE)
            .rev()
            .cloned()
            .collect();

        excerpt.push(clamp_line(line));

        self.diagnosis = Some(diagnosis);
        self.excerpt = Some(excerpt);
        self.pending_after = EXCERPT_AFTER;
    }
}

#[derive(Clone, Default)]
pub(crate) struct CrashWatch {
    inner: Arc<Mutex<Watched>>,
    missing: Arc<Mutex<MissingScan>>,
}

impl CrashWatch {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn observe(&self, line: &str) {
        self.observe_censored(line, line);
    }

    pub(crate) fn observe_censored(&self, raw: &str, line: &str) {
        if let Ok(mut scan) = self.missing.lock() {
            scan.observe(line);
        }

        let Ok(mut watched) = self.inner.lock() else {
            return;
        };

        watched.note_crash_report(line);
        watched.buffer(line);
        watched.extend_excerpt(line);
        watched.capture_suspects(line);
        watched.capture_culprits(line);
        watched.capture_problems(line);
        watched.resolve_native_frame(line);
        watched.capture_diagnosis(raw, line);
    }

    pub(crate) fn observe_uncensored(&self, line: &str) {
        let stopped = line.contains(STOP_MARKER);
        let found = missing_java_file(line);
        if !stopped && found.is_none() {
            return;
        }
        if let Ok(mut watched) = self.inner.lock() {
            watched.stopped |= stopped;
            if let Some(found) = found {
                watched.missing_java_file.get_or_insert(found);
            }
        }
    }

    fn with<T>(&self, read: impl FnOnce(&Watched) -> T) -> Option<T> {
        self.inner.lock().ok().map(|watched| read(&watched))
    }

    pub(crate) fn reported_crash(&self) -> bool {
        self.with(|watched| watched.crash_report).unwrap_or(false)
    }

    pub(crate) fn load_failed(&self) -> bool {
        self.with(|watched| watched.load_failed).unwrap_or(false)
    }

    pub(crate) fn suspects(&self) -> Vec<String> {
        self.with(Watched::suspects).unwrap_or_default()
    }

    pub(crate) fn document(&self) -> String {
        self.with(Watched::document).unwrap_or_default()
    }

    pub(crate) fn excerpt(&self) -> Vec<String> {
        self.with(Watched::excerpt).unwrap_or_default()
    }

    pub(crate) fn take(&self) -> Option<CrashDiagnosis> {
        self.inner
            .lock()
            .ok()
            .and_then(|mut watched| watched.take_diagnosis())
    }

    pub(crate) fn missing_java_file(&self) -> Option<MissingJavaFile> {
        self.with(|watched| watched.missing_java_file.clone())
            .flatten()
    }

    pub(crate) fn stopped(&self) -> bool {
        self.with(|watched| watched.stopped).unwrap_or(false)
    }

    pub(crate) fn take_missing(&self) -> LogFindings {
        self.missing
            .lock()
            .map(|mut scan| scan.finish(Some(CRASH_WINDOW)))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn a_missing_jdk_file_is_read_from_the_exception() {
        let windows = r"C:\Users\PC\AppData\Roaming\Polyfrost\OneClient\metadata\java\microsoft-jdk-25.0.5.0.2-windows-x64\jdk-25.0.5.0.2+1\lib\tzdb.dat";
        let windows_line = format!(
            "Caused by: [CIRCULAR REFERENCE: java.lang.ExceptionInInitializerError: Exception java.lang.Error: java.io.FileNotFoundException: {windows} (The system cannot find the file specified) [in thread \"main\"]]"
        );
        let unix =
            "/home/me/.local/share/OneClient/metadata/java/zulu21-1/zulu21.0.12/lib/tzdb.dat";
        let unix_line = format!(
            "Caused by: java.lang.Error: java.io.FileNotFoundException: {unix} (No such file or directory)"
        );
        let bare = format!("java.io.FileNotFoundException: {unix}]");

        assert_eq!(file_not_found(&windows_line), Some(windows));
        assert_eq!(file_not_found(&unix_line), Some(unix));
        assert_eq!(file_not_found(&bare), Some(unix));
        assert_eq!(file_not_found("[main/INFO]: Loading Minecraft"), None);

        assert_eq!(
            missing_java_file(&windows_line),
            Some(MissingJavaFile::File(PathBuf::from(
                r"microsoft-jdk-25.0.5.0.2-windows-x64\jdk-25.0.5.0.2+1\lib\tzdb.dat"
            )))
        );
        assert_eq!(
            file_in_java_dir(unix),
            Some("zulu21-1/zulu21.0.12/lib/tzdb.dat")
        );
        assert_eq!(
            file_in_java_dir(
                "C:\\Users\\J\u{fffd}rg\\OneClient\\Metadata\\Java\\zulu21-1\\lib\\tzdb.dat"
            ),
            Some(r"zulu21-1\lib\tzdb.dat")
        );

        for other in [
            r"C:\Users\PC\AppData\Roaming\Polyfrost\OneClient\clusters\1.21.11\config\sodium-options.json",
            r"C:\Users\PC\AppData\Roaming\Polyfrost\OneClient\metadata\javafx\lib\tzdb.dat",
            "/usr/lib/jvm/java-25/lib/tzdb.dat",
        ] {
            assert_eq!(file_in_java_dir(other), None);
        }
    }

    #[test]
    fn java_8_names_a_missing_jdk_library_without_a_folder() {
        for (line, library) in [
            (
                "Exception in thread \"main\" java.lang.UnsatisfiedLinkError: no nio in java.library.path",
                "nio",
            ),
            (
                "java.lang.UnsatisfiedLinkError: no awt in java.library.path",
                "awt",
            ),
        ] {
            assert_eq!(
                missing_java_file(line),
                Some(MissingJavaFile::Library(library.to_string()))
            );
        }
        for line in [
            "java.lang.UnsatisfiedLinkError: no lwjgl in java.library.path",
            "java.lang.UnsatisfiedLinkError: no lwjgl64 in java.library.path",
            "java.lang.UnsatisfiedLinkError: no jinput-dx8_64 in java.library.path",
        ] {
            assert_eq!(missing_java_file(line), None);
        }
    }

    #[test]
    fn a_missing_jdk_library_is_named() {
        let bin = "C:\\Users\\J\u{fffd}rg\\OneClient\\metadata\\java\\jdk 25\\bin";
        let plain = format!("java.lang.UnsatisfiedLinkError: no awt in system library path: {bin}");
        let nested = format!(
            "Caused by: java.lang.ExceptionInInitializerError: Exception java.lang.UnsatisfiedLinkError: no extnet in system library path: {bin} [in thread \"Render thread\"]"
        );

        assert_eq!(
            missing_java_file(&plain),
            Some(MissingJavaFile::Library("awt".to_string()))
        );
        assert_eq!(
            missing_java_file(&nested),
            Some(MissingJavaFile::Library("extnet".to_string()))
        );
        assert_eq!(
            missing_java_file(
                "java.lang.UnsatisfiedLinkError: no lwjgl in java.library.path: /tmp"
            ),
            None
        );

        let watch = CrashWatch::new();
        watch.observe_uncensored("[main/INFO]: Loading Minecraft");
        watch.observe_uncensored(&nested);
        watch.observe_uncensored(&plain);
        assert_eq!(
            watch.missing_java_file().map(|missing| missing.name()),
            Some("extnet".to_string())
        );
        assert!(!watch.stopped());
        watch.observe_uncensored("[Render thread/INFO]: Stopping!");
        assert!(watch.stopped());
    }

    #[test]
    fn the_shutdown_watchdog_is_recognised() {
        // Both lines are copied from a real 26.2 watchdog report
        let frame = "\tat knot//com.mojang.blaze3d.platform.ClientShutdownWatchdog\
                     .lambda$startShutdownWatchdog$0(ClientShutdownWatchdog.java:44)";
        assert_eq!(diagnose(frame), Some(CrashDiagnosis::ShutdownTimeout));
        assert_eq!(
            diagnose("-- Client watchdog shutdown details --"),
            Some(CrashDiagnosis::ShutdownTimeout)
        );
    }

    #[test]
    fn a_flag_java_does_not_know_is_named() {
        let diagnose = |line: &str| {
            let watch = CrashWatch::new();
            watch.observe(line);
            watch.take()
        };
        for (line, option) in [
            (
                "Unrecognized VM option 'UseCompactObjectHeaders'",
                "UseCompactObjectHeaders",
            ),
            (
                "Error: VM option 'UseCompactObjectHeaders' is experimental and must be enabled \
                 via -XX:+UnlockExperimentalVMOptions.",
                "UseCompactObjectHeaders",
            ),
            ("Improperly specified VM option 'MaxRAM=lots'", "MaxRAM"),
            ("Unexpected +/- setting in VM option 'MaxRAM'", "MaxRAM"),
            (
                "Missing +/- setting for VM option 'UseG1GC=maybe'",
                "UseG1GC",
            ),
            (
                "Unrecognized option: --enable-preview-x",
                "--enable-preview-x",
            ),
            (
                "Unrecognized option: --module-path=/Users/[censored]/my mods",
                "--module-path",
            ),
            ("Invalid maximum heap size: -Xmxno", "-Xmx"),
            ("Invalid initial heap size: -Xms1Gb", "-Xms"),
            ("Invalid thread stack size: -Xss-1", "-Xss"),
            (
                "Invalid maximum heap size: -XX:MaxHeapSize=0",
                "MaxHeapSize",
            ),
            ("Unrecognized VM option 'Use-G1GC'", "Use-G1GC"),
        ] {
            let diagnosis = diagnose(line);
            assert_eq!(
                diagnosis,
                Some(CrashDiagnosis::UnknownJvmOption {
                    option: option.to_string(),
                    experimental: line.contains("is experimental"),
                }),
                "{line}"
            );
            assert_eq!(diagnosis.unwrap().remedy(), None);
        }
        assert_eq!(
            diagnose("[main/INFO]: Unrecognized option in config: foo bar"),
            None
        );
        assert_eq!(diagnose("Unrecognized option: /Users/max/mods"), None);

        let body = |line| diagnose(line).unwrap().body();
        assert!(body("Invalid maximum heap size: -Xmx0M").contains("Memory"));
        assert!(
            body(
                "Error: VM option 'UseEpsilonGC' is experimental and must be enabled via \
                 -XX:+UnlockExperimentalVMOptions."
            )
            .contains("-XX:+UnlockExperimentalVMOptions")
        );
    }

    #[test]
    fn a_flag_is_named_from_the_line_before_censoring() {
        let watch = CrashWatch::new();
        watch.observe_censored(
            "Unrecognized VM option 'MaxRAM'",
            "Unrecognized VM option '[censored]RAM'",
        );
        assert_eq!(
            watch.take(),
            Some(CrashDiagnosis::UnknownJvmOption {
                option: "MaxRAM".to_string(),
                experimental: false,
            })
        );
        assert_eq!(
            watch.excerpt(),
            vec!["Unrecognized VM option '[censored]RAM'"]
        );

        let watch = CrashWatch::new();
        let raw = "Unrecognized option: --eyJhbGci.eyJzdWIi.c2ln";
        watch.observe_censored(raw, &oneclient_cluster::logs::censor(raw));
        assert_eq!(
            watch.take(),
            Some(CrashDiagnosis::UnknownJvmOption {
                option: "--[censored]".to_string(),
                experimental: false,
            })
        );
    }

    #[test]
    fn a_slow_shutdown_offers_no_repair() {
        assert_eq!(CrashDiagnosis::ShutdownTimeout.remedy(), None);
        assert!(!CrashDiagnosis::ShutdownTimeout.is_fatal());
    }

    #[test]
    fn damage_outranks_a_slow_shutdown() {
        let line = "ClientShutdownWatchdog saw java.util.zip.ZipException: bad.jar";
        assert!(matches!(
            diagnose(line),
            Some(CrashDiagnosis::CorruptArchive { .. })
        ));
    }

    #[test]
    fn a_zip_exception_is_recognised() {
        let diagnosis = diagnose("java.util.zip.ZipException: error in opening zip file");
        assert_eq!(
            diagnosis,
            Some(CrashDiagnosis::CorruptArchive { file: None })
        );
    }

    #[test]
    fn a_nested_zip_exception_is_recognised() {
        let line = "Caused by: java.util.zip.ZipException: zip END header not found";
        assert!(diagnose(line).is_some());
    }

    #[test]
    fn the_jar_is_named_when_the_message_carries_one() {
        let line = "java.util.zip.ZipException: error in opening zip file: \
                    /Users/someone/metadata/libraries/net/fabricmc/fabric-loader-0.15.jar";

        assert_eq!(
            diagnose(line),
            Some(CrashDiagnosis::CorruptArchive {
                file: Some("fabric-loader-0.15.jar".to_string()),
            })
        );
    }

    #[test]
    fn a_windows_path_is_reduced_to_its_file_name() {
        let line =
            r"Error: Invalid or corrupt jarfile C:\Users\someone\metadata\libraries\asm-9.7.jar";

        assert_eq!(
            diagnose(line),
            Some(CrashDiagnosis::CorruptArchive {
                file: Some("asm-9.7.jar".to_string()),
            })
        );
    }

    #[test]
    fn a_bracketed_fabric_path_with_spaces_is_named() {
        let line = r"Caused by: java.lang.RuntimeException: Error analyzing [D:\OneClient\clusters\2sas Profile\mods\polyplus-2.5.0+1.21.11.jar]: java.util.zip.ZipException: zip END header not found";

        assert_eq!(
            diagnose(line),
            Some(CrashDiagnosis::CorruptArchive {
                file: Some("polyplus-2.5.0+1.21.11.jar".to_string()),
            })
        );
    }

    #[test]
    fn a_damaged_jar_outranks_fabrics_bare_mod_discovery_failure() {
        let watch = CrashWatch::new();

        for line in [
            "[13:00:59] [main/ERROR]: Incompatible mods found!",
            "net.fabricmc.loader.impl.FormattedException: net.fabricmc.loader.impl.discovery.ModResolutionException: Mod discovery failed!",
            "Caused by: net.fabricmc.loader.impl.discovery.ModResolutionException: Mod discovery failed!",
            r"Caused by: java.lang.RuntimeException: Error analyzing [D:\OneClient\clusters\2sas Profile\mods\polyplus-2.5.0+1.21.11.jar]: java.util.zip.ZipException: zip END header not found",
            "Caused by: java.util.zip.ZipException: zip END header not found",
        ] {
            watch.observe(line);
        }

        assert!(watch.load_failed());
        let diagnosis = watch.take();
        assert_eq!(
            diagnosis,
            Some(CrashDiagnosis::CorruptArchive {
                file: Some("polyplus-2.5.0+1.21.11.jar".to_string()),
            })
        );
        assert_eq!(
            diagnosis.and_then(|diagnosis| diagnosis.remedy()),
            Some(CrashRemedy::VerifyFiles)
        );
    }

    #[test]
    fn a_zip_error_before_the_loader_failure_still_counts_as_a_failed_load() {
        let watch = CrashWatch::new();

        watch.observe("java.util.zip.ZipException: zip END header not found");
        watch.observe("[13:00:59] [main/ERROR]: Incompatible mods found!");

        assert!(watch.load_failed());
        assert!(matches!(
            watch.take(),
            Some(CrashDiagnosis::CorruptArchive { .. })
        ));
    }

    #[test]
    fn a_named_mod_problem_keeps_its_place_over_a_later_zip_error() {
        let watch = CrashWatch::new();

        watch.observe("[main/ERROR]: Incompatible mods found!");
        watch.observe(
            " - Mod 'Poly+' (polyplus) 2.5.0 requires any version of fabric-api, which is missing!",
        );
        watch.observe("java.util.zip.ZipException: error in opening zip file: other.jar");

        assert!(matches!(
            watch.take(),
            Some(CrashDiagnosis::ModLoadFailure { .. })
        ));
    }

    fn watch_trace(lines: &[&str]) -> CrashWatch {
        let watch = CrashWatch::new();
        watch.observe("---- Minecraft Crash Report ----");
        for line in lines {
            watch.observe(line);
        }
        watch
    }

    const ASM_READING_GARBAGE: [&str; 4] = [
        "Caused by: java.lang.ArrayIndexOutOfBoundsException: Index 151066888 out of bounds for length 10301",
        "\tat org.objectweb.asm.ClassReader.readInt(ClassReader.java:3650)",
        "\tat org.objectweb.asm.ClassReader.readBootstrapMethodsAttribute(ClassReader.java:3489)",
        "\tat org.objectweb.asm.ClassReader.<init>(ClassReader.java:276)",
    ];

    #[test]
    fn class_bytes_asm_cannot_parse_off_disk_are_a_damaged_file() {
        let loaders = [
            "\tat net.fabricmc.loader.impl.transformer.FabricTransformer.transform(FabricTransformer.java:44)",
            "\tat org.quiltmc.loader.impl.transformer.QuiltTransformer.transform(QuiltTransformer.java:54)",
            "\tat MC-BOOTSTRAP/cpw.mods.modlauncher@10.0.9/cpw.mods.modlauncher.ClassTransformer.transform(ClassTransformer.java:75)",
            "\tat net.neoforged.fml.classloading.transformation.ClassTransformer.transform(ClassTransformer.java:71)",
        ];

        for loader in loaders {
            let watch = watch_trace(&[&ASM_READING_GARBAGE[..], &[loader]].concat());
            assert_eq!(
                watch.take(),
                Some(CrashDiagnosis::CorruptArchive { file: None }),
                "{loader}"
            );
        }
    }

    #[test]
    fn a_damaged_class_keeps_the_mods_the_crash_report_suspects() {
        let watch = watch_trace(
            &[
                &ASM_READING_GARBAGE[..],
                &[
                    "\tat net.fabricmc.loader.impl.transformer.FabricTransformer.transform(FabricTransformer.java:44)",
                    "\tSuspected Mods: Minecraft (minecraft), Polydium (polydium), Fabric Loader (fabricloader)",
                ],
            ]
            .concat(),
        );

        assert_eq!(watch.suspects(), vec!["Polydium (polydium)".to_string()]);
        assert_eq!(
            watch.take(),
            Some(CrashDiagnosis::CorruptArchive { file: None })
        );
    }

    #[test]
    fn bad_bytecode_from_a_mod_is_not_a_damaged_file() {
        let in_mixin = watch_trace(&[
            "Caused by: java.lang.ArrayIndexOutOfBoundsException: Index 7 out of bounds for length 3",
            "\tat org.objectweb.asm.ClassReader.readCode(ClassReader.java:1600)",
            "\tat org.objectweb.asm.ClassReader.accept(ClassReader.java:745)",
            "\tat org.spongepowered.asm.mixin.transformer.MixinProcessor.applyMixins(MixinProcessor.java:392)",
        ]);
        let in_a_visitor = watch_trace(&[
            "Caused by: java.lang.ArrayIndexOutOfBoundsException: Index 2 out of bounds for length 2",
            "\tat org.objectweb.asm.ClassReader.readMethod(ClassReader.java:1350)",
            "\tat org.objectweb.asm.ClassReader.accept(ClassReader.java:745)",
            "\tat net.fabricmc.loader.impl.transformer.FabricTransformer.transform(FabricTransformer.java:57)",
        ]);
        let newer_java = watch_trace(&[
            "Caused by: java.lang.IllegalArgumentException: Unsupported class file major version 70",
            "\tat org.objectweb.asm.ClassReader.<init>(ClassReader.java:200)",
            "\tat net.fabricmc.loader.impl.transformer.FabricTransformer.transform(FabricTransformer.java:44)",
        ]);
        let in_a_mod = watch_trace(
            &[
                &ASM_READING_GARBAGE[..],
                &["\tat com.example.Scanner.scan(Scanner.java:12)"],
            ]
            .concat(),
        );

        assert_eq!(in_mixin.take(), None);
        assert_eq!(in_a_visitor.take(), None);
        assert_eq!(newer_java.take(), None);
        assert_eq!(in_a_mod.take(), None);
    }

    #[test]
    fn damaged_class_bytes_inside_an_intact_jar_are_recognised() {
        let line = "java.lang.ClassFormatError: Invalid code attribute name index 0 \
                    in class file org/objectweb/asm/tree/LookupSwitchInsnNode";

        assert_eq!(
            diagnose(line),
            Some(CrashDiagnosis::CorruptArchive { file: None })
        );
    }

    #[test]
    fn the_other_built_in_causes_are_recognised() {
        assert_eq!(
            diagnose("java.lang.OutOfMemoryError: Java heap space"),
            Some(CrashDiagnosis::OutOfMemory)
        );
        assert_eq!(
            diagnose(
                "# There is insufficient memory for the Java Runtime Environment to continue."
            ),
            Some(CrashDiagnosis::NativeOutOfMemory)
        );
        assert_eq!(
            diagnose(
                "# Native memory allocation (malloc) failed to allocate 65552 bytes. \
                 Error detail: Chunk::new"
            ),
            Some(CrashDiagnosis::NativeOutOfMemory)
        );
        assert_eq!(
            diagnose("Error: Could not reserve enough space for 16777216KB object heap"),
            Some(CrashDiagnosis::NativeOutOfMemory)
        );
        assert_eq!(
            diagnose("java.lang.UnsupportedClassVersionError: net/minecraft/client/Main"),
            Some(CrashDiagnosis::UnsupportedJava)
        );
        assert_eq!(
            diagnose("org.lwjgl.LWJGLException: Pixel format not accelerated"),
            Some(CrashDiagnosis::GraphicsDriver)
        );
    }

    #[test]
    fn a_mod_built_for_another_version_is_recognised() {
        for line in [
            "cpw.mods.fml.common.WrongMinecraftVersionException: The mod Foo does not run on 1.8.9",
            "net.minecraftforge.fml.common.MissingModsException: Mod Foo requires [bar]",
            "Missing or unsupported mandatory dependencies:",
            "net.fabricmc.loader.impl.FormattedException: Incompatible mods found!",
            "\t- Mod 'Foo' (foo) 1.0 requires version 1.20.1 of minecraft, \
             but only the wrong version is present: minecraft 1.21!",
        ] {
            assert!(
                matches!(diagnose(line), Some(CrashDiagnosis::ModLoadFailure { .. })),
                "{line}"
            );
        }
    }

    #[test]
    fn a_load_failure_is_fatal_but_a_linkage_error_is_not() {
        let line = "java.lang.NoSuchMethodError: net.minecraft.client.Minecraft.func_71410_x()";
        assert_eq!(diagnose(line), Some(CrashDiagnosis::ModLinkage));

        assert!(
            CrashDiagnosis::ModLoadFailure {
                problems: Vec::new()
            }
            .is_fatal()
        );
        assert!(!CrashDiagnosis::ModLinkage.is_fatal());
        assert!(!CrashDiagnosis::OutOfMemory.is_fatal());
    }

    #[test]
    fn running_out_of_memory_leaves_the_game_broken() {
        let line = "Exception: java.lang.OutOfMemoryError thrown from the \
                    UncaughtExceptionHandler in thread \"MicrophoneThread\"";
        let diagnosis = diagnose(line).expect("an out of memory error");

        assert_eq!(diagnosis, CrashDiagnosis::OutOfMemory);
        assert!(diagnosis.leaves_game_broken());
        assert!(!CrashDiagnosis::ModLinkage.leaves_game_broken());
        assert!(
            !CrashDiagnosis::ModLoadFailure {
                problems: Vec::new()
            }
            .leaves_game_broken()
        );
    }

    #[test]
    fn a_mod_problem_sends_the_user_to_the_mods_list() {
        assert_eq!(
            CrashDiagnosis::ModLoadFailure {
                problems: Vec::new()
            }
            .remedy(),
            Some(CrashRemedy::OpenMods)
        );
        assert_eq!(
            CrashDiagnosis::ModLinkage.remedy(),
            Some(CrashRemedy::OpenMods)
        );
    }

    #[test]
    fn ordinary_game_output_is_not_a_crash() {
        for line in [
            "[Render thread/INFO]: Setting user: Dev",
            "[main/INFO]: Loading 42 mods",
            "Loaded jar file sodium-0.5.jar",
            "[Worker-Main-1/WARN]: Unable to play unknown soundEvent",
            "",
        ] {
            assert_eq!(diagnose(line), None, "{line}");
        }
    }

    #[test]
    fn the_watch_keeps_the_first_cause_not_the_last() {
        let watch = CrashWatch::new();

        watch.observe("[main/INFO]: Loading mods");
        watch.observe("java.util.zip.ZipException: error in opening zip file: first.jar");
        watch.observe("java.util.zip.ZipException: error in opening zip file: second.jar");

        assert_eq!(
            watch.take(),
            Some(CrashDiagnosis::CorruptArchive {
                file: Some("first.jar".to_string()),
            })
        );
    }

    #[test]
    fn a_crash_report_is_noticed_even_with_no_recognised_cause() {
        let watch = CrashWatch::new();
        watch.observe("[main/INFO]: Loading 42 mods");
        assert!(!watch.reported_crash());

        watch.observe("---- Minecraft Crash Report ----");
        watch.observe("// Everything's going to plan. No, really, that was supposed to happen.");

        assert!(watch.reported_crash());
        assert_eq!(watch.take(), None);
    }

    #[test]
    fn the_suspected_mods_line_is_split_into_names() {
        let line =
            "[12:04:11] [Render thread/ERROR]: \tSuspected Mods: Sodium (sodium), Iris (iris)";

        assert_eq!(
            suspected_mods(line),
            Some(vec![
                "Sodium (sodium)".to_string(),
                "Iris (iris)".to_string(),
            ])
        );
    }

    #[test]
    fn a_blameless_suspected_mods_line_names_nobody() {
        for line in [
            "Suspected Mods: Unknown",
            "Suspected Mods: None",
            "Suspected Mods:",
            "Suspected Mods: Minecraft (minecraft)",
            "Suspected Mods: Minecraft (minecraft), Fabric Loader (fabricloader)",
        ] {
            assert_eq!(suspected_mods(line), None, "{line}");
        }
    }

    #[test]
    fn the_vanilla_entry_is_dropped_but_the_mods_beside_it_are_kept() {
        let line = "Suspected Mods: Minecraft (minecraft), Biomes O' Plenty (biomesoplenty)";

        assert_eq!(
            suspected_mods(line),
            Some(vec!["Biomes O' Plenty (biomesoplenty)".to_string()])
        );
    }

    #[test]
    fn loaders_are_dropped_but_the_mods_beside_them_are_kept() {
        for (loader, id) in [
            ("Fabric Loader", "fabricloader"),
            ("Quilt Loader", "quilt_loader"),
            ("Forge", "forge"),
            ("NeoForge", "neoforge"),
        ] {
            let line = format!("\tSuspected Mods: {loader} ({id}), Sodium (sodium)\r");

            assert_eq!(
                suspected_mods(&line),
                Some(vec!["Sodium (sodium)".to_string()]),
                "{id}"
            );
        }
    }

    #[test]
    fn a_pack_vanilla_skipped_is_not_the_crash_cause() {
        let watch = CrashWatch::new();
        watch.observe("[12:07:59] [Render thread/ERROR]: Couldn't load tcdcommons pack\r");
        watch.observe(
            "[12:07:59] [Render thread/ERROR]: Failed to open pack C:\\Users\\Some User\\AppData\\Roaming\\OneClient\\clusters\\Fabric 1.21.11\\mods\\tcdcommons-5.1.0+fabric-1.21.11.jar\r",
        );
        watch.observe(
            "java.util.zip.ZipException: invalid CEN header (bad entry name or comment)\r",
        );
        watch.observe("\tat java.base/java.util.zip.ZipFile$Source.zerror(ZipFile.java:1781)");

        assert_eq!(watch.take(), None);

        watch.observe("java.lang.OutOfMemoryError: Java heap space");

        assert_eq!(watch.take(), Some(CrashDiagnosis::OutOfMemory));
    }

    #[test]
    fn a_pack_failure_far_above_the_zip_error_does_not_hide_it() {
        let watch = CrashWatch::new();
        watch.observe("[Render thread/ERROR]: Failed to open pack /packs/old.zip");
        watch.observe("[Render thread/INFO]: Reloading ResourceManager");
        watch.observe("[Render thread/INFO]: Loaded 12 packs");
        watch.observe("java.util.zip.ZipException: zip END header not found");

        assert_eq!(
            watch.take(),
            Some(CrashDiagnosis::CorruptArchive { file: None })
        );
    }

    #[test]
    fn an_ordinary_line_names_no_suspects() {
        assert_eq!(suspected_mods("[main/INFO]: Loading 42 mods"), None);
    }

    #[test]
    fn the_watch_keeps_the_suspects_named_after_the_cause() {
        let watch = CrashWatch::new();

        watch.observe("java.lang.NoSuchMethodError: net.minecraft.client.Minecraft.func_71410_x()");
        watch.observe("---- Minecraft Crash Report ----");
        watch.observe("\tSuspected Mods: Skytils (skytils)");

        assert_eq!(watch.suspects(), vec!["Skytils (skytils)".to_string()]);
        assert!(watch.reported_crash());
        assert_eq!(watch.take(), Some(CrashDiagnosis::ModLinkage));
    }

    const TOTEM_PARTY_FAILURE: &str = "Caused by: org.spongepowered.asm.mixin.injection.throwables.InjectionError: Critical injection failure: Constant modifier method party$modifyAnimationDuration1(I)I in tpp.mixins.json:TotemRenderMixin from mod totem-party failed injection check, (0/1) succeeded. Scanned 0 target(s). No refMap loaded.";

    #[test]
    fn a_failed_mixin_names_its_mod() {
        for line in [
            TOTEM_PARTY_FAILURE.to_string(),
            format!("{TOTEM_PARTY_FAILURE}\r"),
            "org.spongepowered.asm.mixin.throwables.MixinApplyError: Mixin [tpp.mixins.json:TotemRenderMixin from mod totem-party] from phase [DEFAULT] in config [tpp.mixins.json] FAILED during APPLY".to_string(),
            "[18:49:14] [Render thread/ERROR]: Mixin apply for mod totem-party failed tpp.mixins.json:TotemRenderMixin from mod totem-party -> net.minecraft.client.renderer.ScreenEffectRenderer: org.spongepowered.asm.mixin.injection.throwables.InvalidInjectionException".to_string(),
            "Caused by: org.spongepowered.asm.mixin.injection.throwables.InvalidInjectionException: Critical injection failure: @Inject annotation on onRender could not find any targets matching 'render' in net.minecraft.client.renderer.ScreenEffectRenderer. [PREINJECT Applicator Phase -> tpp.mixins.json:TotemRenderMixin from mod totem-party -> Prepare Injections -> handler$zza000$onRender]".to_string(),
        ] {
            assert_eq!(mixin_culprit(&line), Some("totem-party".to_string()), "{line}");
        }
    }

    #[test]
    fn a_failed_mixin_names_a_bracketed_mod() {
        assert_eq!(
            mixin_culprit(
                "Caused by: org.spongepowered.asm.mixin.throwables.MixinApplyError: Mixin [foo.mixins.json:BarMixin] from phase [DEFAULT] in config [foo.mixins.json] from mod [foo] FAILED during APPLY"
            ),
            Some("foo".to_string())
        );
    }

    #[test]
    fn a_failed_mixin_names_a_mod_followed_by_punctuation() {
        assert_eq!(
            mixin_culprit(
                "Caused by: org.spongepowered.asm.mixin.injection.throwables.InvalidInjectionException: Invalid descriptor on foo.mixins.json:BarMixin from mod foo! Expected (Lnet/minecraft/class_310;)V but found ()V"
            ),
            Some("foo".to_string())
        );
    }

    #[test]
    fn mixin_lines_that_are_not_failures_name_nobody() {
        for line in [
            "java.lang.RuntimeException: Mixin transformation of net.minecraft.client.renderer.ScreenEffectRenderer failed",
            "Caused by: org.spongepowered.asm.mixin.transformer.throwables.MixinTransformerError: An unexpected critical error was encountered",
            "[18:49:14] [Render thread/WARN]: @ModifyConstant conflict. Skipping tpp.mixins.json:TotemRenderMixin from mod totem-party->@ModifyConstant::party$modifyAnimationDuration1(I)I with priority 1000, already redirected by totemtweaks.mixins.json:TotemPopRenderMixin from mod totemtweaks",
            "[18:48:57] [main/WARN]: @Mixin target com.mojang.Foo was not found macos_input_fixes.client.mixins.json:VulkanGpuSurfaceMixin18 from mod macos_input_fixes",
            "Caused by: org.spongepowered.asm.mixin.throwables.MixinApplyError: Mixin [foo.mixins.json:BarMixin] from phase [DEFAULT] in config [foo.mixins.json] FAILED during APPLY",
        ] {
            assert_eq!(mixin_culprit(line), None, "{line}");
        }
    }

    #[test]
    fn the_failed_mixins_mod_replaces_the_stack_frame_guesses() {
        let watch = CrashWatch::new();

        for line in [
            "[18:49:14] [Render thread/WARN]: @ModifyConstant conflict. Skipping tpp.mixins.json:TotemRenderMixin from mod totem-party->@ModifyConstant::party$modifyAnimationDuration1(I)I with priority 1000, already redirected by totemtweaks.mixins.json:TotemPopRenderMixin from mod totemtweaks",
            "---- Minecraft Crash Report ----\r",
            "java.lang.RuntimeException: Mixin transformation of net.minecraft.client.renderer.ScreenEffectRenderer failed\r",
            "Caused by: org.spongepowered.asm.mixin.transformer.throwables.MixinTransformerError: An unexpected critical error was encountered\r",
            &format!("{TOTEM_PARTY_FAILURE}\r"),
            "\t\ttotem-party: Totem Party Popper 5.0.0-1.26.1\r",
            "\t\ttotemcounter: TotemCounter 1.12.1+mc26.1\r",
            "\t\ttotemtweaks: Totem Tweaks 1.3.0\r",
            "\tSuspected Mods: Minecraft (minecraft), Fabric Loader (fabricloader), LibJF Unsafe (libjf-unsafe-v0)\r",
        ] {
            watch.observe(line);
        }

        assert_eq!(
            watch.suspects(),
            vec!["Totem Party Popper (totem-party)".to_string()]
        );
    }

    #[test]
    fn a_failed_mixins_mod_missing_from_the_mod_list_is_named_by_id() {
        let watch = CrashWatch::new();
        watch.observe("---- Minecraft Crash Report ----");
        watch.observe(TOTEM_PARTY_FAILURE);
        watch.observe("\tSuspected Mods: Fabric Loader (fabricloader)");

        assert_eq!(watch.suspects(), vec!["totem-party".to_string()]);
    }

    #[test]
    fn a_mixin_failure_the_game_survived_does_not_replace_the_reports_suspects() {
        let watch = CrashWatch::new();
        watch.observe("[18:49:14] [Render thread/WARN]: Mixin apply for mod totem-party failed tpp.mixins.json:TotemRenderMixin from mod totem-party -> net.minecraft.client.renderer.ScreenEffectRenderer: org.spongepowered.asm.mixin.injection.throwables.InvalidInjectionException");
        watch.observe(TOTEM_PARTY_FAILURE);
        watch.observe("---- Minecraft Crash Report ----");
        watch.observe("java.lang.NoSuchMethodError: net.minecraft.client.Minecraft.func_71410_x()");
        watch.observe("\tSuspected Mods: Skytils (skytils)");

        assert_eq!(watch.suspects(), vec!["Skytils (skytils)".to_string()]);
    }

    #[test]
    fn a_forge_mod_list_gives_the_failed_mixins_mod_its_name() {
        assert_eq!(
            listed_name(
                "\t\ttotemparty-1.0.jar                |Totem Party Popper            |totem-party                   |5.0.0               |DONE      |Manifest: NOSIGNATURE\r",
                "totem-party"
            ),
            Some("Totem Party Popper".to_string())
        );
        assert_eq!(
            listed_name("\t\ttotemtweaks: Totem Tweaks 1.3.0", "totem-party"),
            None
        );
    }

    #[test]
    fn a_session_with_no_crash_reporter_names_no_suspects() {
        let watch = CrashWatch::new();
        watch.observe("java.lang.OutOfMemoryError: Java heap space");

        assert!(watch.suspects().is_empty());
    }

    #[test]
    fn a_native_crash_is_recognised() {
        for line in [
            "#  EXCEPTION_ACCESS_VIOLATION (0xc0000005) at pc=0x00007ffb1e2d1e40, pid=8452",
            "#  SIGSEGV (0xb) at pc=0x00007f8a1c0d1e40, pid=8452, tid=8460",
        ] {
            assert_eq!(
                diagnose(line),
                Some(CrashDiagnosis::NativeCrash { frame: None }),
                "{line}"
            );
        }
    }

    #[test]
    fn the_problematic_frame_is_read_off_a_native_dump() {
        assert_eq!(
            native_frame("# C  [atio6axx.dll+0x9d1e40]"),
            Some("atio6axx.dll".to_string())
        );
        assert_eq!(
            native_frame("# V  [jvm.dll+0x5a1b2c]"),
            Some("jvm.dll".to_string())
        );
        assert_eq!(
            native_frame("# C  [libGLX_nvidia.so.0+0x2b1c40]"),
            Some("libGLX_nvidia.so.0".to_string())
        );
        assert_eq!(
            native_frame("# j  me.jellysquid.mods.sodium.client.render.Chunk.build()V+12"),
            Some("me.jellysquid.mods.sodium.client.render.Chunk.build()V+12".to_string())
        );
    }

    #[test]
    fn the_watch_names_the_library_that_died() {
        let watch = CrashWatch::new();

        watch.observe("# A fatal error has been detected by the Java Runtime Environment:");
        watch.observe("#");
        watch.observe("#  EXCEPTION_ACCESS_VIOLATION (0xc0000005) at pc=0x00007ffb1e2d1e40");
        watch.observe("#");
        watch.observe("# Problematic frame:");
        watch.observe("# C  [atio6axx.dll+0x9d1e40]");

        assert!(watch.reported_crash());
        assert_eq!(
            watch.take(),
            Some(CrashDiagnosis::NativeCrash {
                frame: Some("atio6axx.dll".to_string()),
            })
        );
    }

    #[test]
    fn a_native_crash_gets_a_title_that_names_the_library() {
        let crash = CrashDiagnosis::NativeCrash {
            frame: Some("atio6axx.dll".to_string()),
        };

        assert_eq!(crash.title(), "atio6axx.dll crashed the game");
        assert!(crash.body().contains("atio6axx.dll"));
        assert_eq!(crash.remedy(), Some(CrashRemedy::OpenMods));

        assert_eq!(
            CrashDiagnosis::NativeCrash { frame: None }.title(),
            "The game crashed outside Java"
        );
    }

    #[test]
    fn a_frame_named_after_an_earlier_cause_does_not_overwrite_it() {
        let watch = CrashWatch::new();

        watch.observe("java.lang.OutOfMemoryError: Java heap space");
        watch.observe("# Problematic frame:");
        watch.observe("# C  [atio6axx.dll+0x9d1e40]");

        assert_eq!(watch.take(), Some(CrashDiagnosis::OutOfMemory));
    }

    #[test]
    fn a_clean_session_diagnoses_nothing() {
        let watch = CrashWatch::new();
        watch.observe("[Render thread/INFO]: Stopping!");
        assert_eq!(watch.take(), None);
    }

    fn needs(requester: Option<&str>, missing: MissingTarget) -> Vec<MissingDependency> {
        vec![MissingDependency {
            requester: requester.map(str::to_string),
            missing,
            frames: Vec::new(),
        }]
    }

    #[test]
    fn fabric_names_the_mod_and_the_missing_dependency() {
        assert_eq!(
            missing_dependencies(
                "\t - Mod 'Sodium Extra' (sodium-extra) 0.5.1 requires any version of fabric-api, which is missing!"
            ),
            needs(
                Some("sodium-extra"),
                MissingTarget::Mod("fabric-api".into())
            )
        );
        assert_eq!(
            missing_dependencies(
                "\t - Mod 'Mod Menu' (modmenu) 9.0.0 requires version 0.90.0 or later of 'Fabric API' (fabric-api), which is missing!"
            ),
            needs(Some("modmenu"), MissingTarget::Mod("fabric-api".into()))
        );
        assert_eq!(
            missing_dependencies(
                "\t - Mod 'Old' (old) 1.0 requires any version of mod cloth-config2, which is missing!"
            ),
            needs(Some("old"), MissingTarget::Mod("cloth-config2".into()))
        );
    }

    #[test]
    fn fabric_optional_dependencies_are_not_missing() {
        assert!(
            missing_dependencies(
                "\t - Mod 'Mod Menu' (modmenu) 9.0.0 recommends any version of fabric-api, which is missing!"
            )
            .is_empty()
        );
        assert!(
            missing_dependencies(
                "\t - Mod 'Mod Menu' (modmenu) 9.0.0 suggests version 1.0 or later of 'Cloth Config' (cloth-config), which is missing!"
            )
            .is_empty()
        );
    }

    #[test]
    fn forge_reports_only_the_missing_ones() {
        assert_eq!(
            missing_dependencies(
                "\tMod ID: 'cloth_config', Requested by: 'examplemod', Expected range: '[11,)', Actual version: '[MISSING]'"
            ),
            needs(
                Some("examplemod"),
                MissingTarget::Mod("cloth_config".into())
            )
        );
        assert!(
            missing_dependencies(
                "\tMod ID: 'cloth_config', Requested by: 'examplemod', Expected range: '[11,)', Actual version: '10.1'"
            )
            .is_empty()
        );
    }

    #[test]
    fn a_mod_name_with_brackets_still_finds_the_id() {
        assert_eq!(
            missing_dependencies(
                "\t - Mod 'Zoomify (Fabric)' (zoomify) 2.0 requires any version of yet_another_config_lib_v3, which is missing!"
            ),
            needs(
                Some("zoomify"),
                MissingTarget::Mod("yet_another_config_lib_v3".into())
            )
        );
    }

    #[test]
    fn a_version_range_is_not_read_as_a_mod() {
        assert_eq!(
            missing_dependencies(
                "net.minecraftforge.fml.common.MissingModsException: Mod a (A) requires [b@[1.0, 2.0)]"
            ),
            needs(Some("a"), MissingTarget::Mod("b".into()))
        );
    }

    #[test]
    fn legacy_forge_lists_every_missing_mod() {
        assert_eq!(
            missing_dependencies(
                "net.minecraftforge.fml.common.MissingModsException: Mod sba (SkyblockAddons) requires [oneconfig@[1.0,), essential]"
            ),
            vec![
                MissingDependency {
                    requester: Some("sba".into()),
                    missing: MissingTarget::Mod("oneconfig".into()),
                    frames: Vec::new(),
                },
                MissingDependency {
                    requester: Some("sba".into()),
                    missing: MissingTarget::Mod("essential".into()),
                    frames: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn a_missing_class_has_no_known_requester() {
        assert_eq!(
            missing_dependencies("java.lang.NoClassDefFoundError: gg/essential/api/EssentialAPI"),
            needs(
                None,
                MissingTarget::Class("gg/essential/api/EssentialAPI".into())
            )
        );
        assert!(
            missing_dependencies("java.lang.NoClassDefFoundError: java/awt/Toolkit").is_empty()
        );
    }

    #[test]
    fn the_watch_collects_missing_dependencies_alongside_a_diagnosis() {
        let watch = CrashWatch::new();
        watch.observe("java.util.zip.ZipException: error in opening zip file");
        watch.observe("java.lang.NoClassDefFoundError: a/B");
        watch.observe("java.lang.NoClassDefFoundError: a/B");

        assert!(watch.take().is_some());
        assert_eq!(watch.take_missing().classes.len(), 1);
        assert_eq!(watch.take_missing(), LogFindings::default());
    }

    #[test]
    fn forge_189_logs_the_missing_mods_in_its_own_words() {
        assert_eq!(
            missing_dependencies(
                "[Client thread/ERROR] [FML]: The mod sba (SkyblockAddons) requires mods [oneconfig] to be available"
            ),
            needs(Some("sba"), MissingTarget::Mod("oneconfig".into()))
        );
    }

    #[test]
    fn loader_messages_are_sure_and_class_errors_are_not() {
        let watch = CrashWatch::new();
        watch.observe(
            "\t - Mod 'Mod Menu' (modmenu) 9.0.0 requires any version of fabric-api, which is missing!",
        );
        watch.observe("java.lang.NoClassDefFoundError: a/B");

        let findings = watch.take_missing();
        assert_eq!(findings.sure.len(), 1);
        assert_eq!(findings.classes.len(), 1);
    }

    #[test]
    fn the_stack_under_a_missing_class_names_the_mods_in_it() {
        let watch = CrashWatch::new();
        for line in [
            "java.lang.NoClassDefFoundError: gg/essential/api/EssentialAPI",
            "\tat java.base/java.lang.Class.forName0(Native Method)",
            "\tat TRANSFORMER/minecraft@1.20.1/net.minecraft.client.Minecraft.<init>(Minecraft.java:1)",
            "\tat TRANSFORMER/coolmod@1.0/com.example.cool.CoolMod.init(CoolMod.java:42)",
            "\tat com.example.cool.CoolMod$Inner.run(CoolMod.java:50)",
            "Caused by: java.lang.ClassNotFoundException: gg.essential.api.EssentialAPI",
            "\t... 12 more",
            "[Render thread/INFO]: Stopping!",
            "\tat com.example.other.Unrelated.run(Unrelated.java:1)",
        ] {
            watch.observe(line);
        }

        let classes = watch.take_missing().classes;
        assert_eq!(classes.len(), 1);
        assert_eq!(
            classes[0].frames,
            ["com/example/cool/CoolMod", "com/example/cool/CoolMod$Inner"]
        );
    }

    #[test]
    fn a_class_error_long_before_the_end_is_not_trusted() {
        let watch = CrashWatch::new();
        watch.observe("java.lang.NoClassDefFoundError: dev/emi/emi/api/EmiPlugin");
        for _ in 0..CRASH_WINDOW {
            watch.observe("[Render thread/INFO]: still playing");
        }
        watch.observe("java.lang.NullPointerException: the real problem");

        assert!(watch.take_missing().classes.is_empty());
    }

    #[test]
    fn ordinary_lines_name_no_missing_dependency() {
        for line in [
            "[main/INFO]: Loading 42 mods",
            "[Render thread/WARN]: Missing sound for event: minecraft:item.goat_horn.play",
            "",
        ] {
            assert!(missing_dependencies(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn taking_a_diagnosis_consumes_it() {
        let watch = CrashWatch::new();
        watch.observe("java.util.zip.ZipException: error in opening zip file");

        assert!(watch.take().is_some());
        assert!(
            watch.take().is_none(),
            "a diagnosis must not be reported twice"
        );
    }

    #[test]
    fn the_document_carries_every_line_for_multi_cause_rules() {
        let watch = CrashWatch::new();
        watch.observe("java.lang.NullPointerException: Initializing game");
        watch.observe("\tat net.minecraft.client.Minecraft.run");
        watch.observe("\tat bingobrewers.Overlay.render");

        let document = watch.document();
        assert!(document.contains("NullPointerException"));
        assert!(document.contains("bingobrewers"));
    }

    #[test]
    fn the_document_stays_bounded() {
        let watch = CrashWatch::new();
        let line = "x".repeat(1024);
        for _ in 0..400 {
            watch.observe(&line);
        }

        assert!(
            watch.document().len() <= DOCUMENT_BUDGET + 1024,
            "{}",
            watch.document().len()
        );
    }

    #[test]
    fn the_excerpt_starts_at_the_cause_and_carries_the_stack() {
        let watch = CrashWatch::new();
        watch.observe("[main/INFO]: Loading mods");
        watch.observe("[main/INFO]: Almost there");
        watch.observe("java.util.zip.ZipException: error in opening zip file");
        watch.observe("\tat java.util.zip.ZipFile.open");

        let excerpt = watch.excerpt();
        assert!(excerpt.contains(&"[main/INFO]: Almost there".to_string()));
        assert!(
            excerpt
                .iter()
                .any(|line| line.contains("java.util.zip.ZipException"))
        );
        assert!(excerpt.iter().any(|line| line.contains("ZipFile.open")));
    }

    #[test]
    fn an_unrecognised_crash_still_yields_the_tail() {
        let watch = CrashWatch::new();
        for n in 0..40 {
            watch.observe(&format!("line {n}"));
        }

        let excerpt = watch.excerpt();
        assert!(!excerpt.is_empty());
        assert_eq!(excerpt.last().unwrap(), "line 39");
    }

    const FABRIC_RECOMMENDS_WARNING: &str = " - 'Minecraft' (minecraft) 26.3 recommends any version \
         after 15.0.0-alpha.5 of Fabulously Optimized, which is missing!";

    const IRIS_NEEDS_SODIUM: &str =
        " - 'Iris' (iris) 1.8.0 requires any version of sodium, which is missing!";

    fn problems_of(diagnosis: Option<CrashDiagnosis>) -> Vec<ModProblem> {
        match diagnosis {
            Some(CrashDiagnosis::ModLoadFailure { problems }) => problems,
            other => panic!("expected a mod load failure, got {other:?}"),
        }
    }

    #[test]
    fn the_watch_gathers_problems_listed_after_the_header() {
        let watch = CrashWatch::new();
        watch.observe("[main/ERROR]: Incompatible mods found!");
        watch.observe("A potential solution has been determined:");
        watch.observe("\t - Install fabric-api, any version.");
        watch.observe(
            " - 'Indium' (indium) 1.0.27 requires any version of fabric-api, which is missing!",
        );
        watch.observe(
            " - 'Sodium Extra' (sodium-extra) 0.5.1 requires any version of fabric-api, \
             which is missing!",
        );
        watch.observe(
            " - 'Indium' (indium) 1.0.27 requires any version of fabric-api, which is missing!",
        );

        let names: Vec<String> = problems_of(watch.take())
            .into_iter()
            .filter_map(|problem| problem.required_by.map(|by| by.name))
            .collect();
        assert_eq!(names, vec!["Indium", "Sodium Extra"]);
    }

    #[test]
    fn the_cause_in_the_crash_report_outranks_an_earlier_warning() {
        let watch = CrashWatch::new();
        watch.observe("[WARN]: Caught java.lang.NoSuchMethodError in an optional integration");
        watch.observe("---- Minecraft Crash Report ----");
        watch.observe("java.lang.UnsupportedClassVersionError: bad class");
        watch.observe("java.lang.NoSuchFieldError: later noise");

        assert_eq!(watch.take(), Some(CrashDiagnosis::UnsupportedJava));
    }

    #[test]
    fn running_out_of_memory_outranks_an_earlier_warning() {
        let watch = CrashWatch::new();
        watch.observe("[WARN]: java.util.zip.ZipException: broken resource pack");
        watch.observe("java.lang.OutOfMemoryError: Java heap space");

        assert_eq!(watch.take(), Some(CrashDiagnosis::OutOfMemory));
    }

    #[test]
    fn a_large_pack_is_counted_in_full() {
        let watch = CrashWatch::new();
        watch.observe("[main/ERROR]: Incompatible mods found!");
        for n in 0..30 {
            watch.observe(&format!(
                " - 'Mod {n}' (mod{n}) 1.0 requires any version of fabric-api, which is missing!"
            ));
        }

        let crash = watch.take().expect("a mod load failure");
        assert_eq!(crash.title(), "30 mods need Fabric API");
        assert!(crash.body().contains("And 26 more."));
    }

    #[test]
    fn current_fabric_errors_reach_the_dialog_through_the_watch() {
        let watch = CrashWatch::new();
        watch.observe("[main/ERROR]: Incompatible mods found!");
        watch.observe(IRIS_NEEDS_SODIUM);

        let crash = watch.take().expect("a mod load failure");
        assert_eq!(crash.title(), "Iris needs sodium");

        let issues = crash.mod_issues();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].target.name, "sodium");
        assert_eq!(issues[0].sources[0].name, "Iris");
        assert_eq!(issues[0].sources[0].version.as_deref(), Some("1.8.0"));
    }

    #[test]
    fn an_incompatible_pair_reaches_the_dialog_through_the_watch() {
        let watch = CrashWatch::new();
        watch.observe("[main/ERROR]: Incompatible mods found!");
        watch.observe(
            " - 'Sodium' (sodium) 0.6.0 is incompatible with any version of 'OptiFabric' \
             (optifabric), but a matching version is present: 1.14.3!",
        );

        let crash = watch.take().expect("a mod load failure");
        assert_eq!(crash.title(), "Sodium is incompatible with OptiFabric");
        assert_eq!(crash.remedy(), Some(CrashRemedy::OpenMods));
    }

    #[test]
    fn a_named_problem_outranks_an_earlier_cause() {
        let watch = CrashWatch::new();
        watch.observe("java.util.zip.ZipException: error in opening zip file: optional.jar");
        watch.observe("[main/ERROR]: Incompatible mods found!");
        watch.observe(IRIS_NEEDS_SODIUM);

        let excerpt = watch.excerpt();
        let problems = problems_of(watch.take());

        assert_eq!(problems.len(), 1);
        assert!(
            excerpt
                .iter()
                .any(|line| line.contains("requires any version of sodium"))
        );
    }

    #[test]
    fn a_loader_error_without_details_keeps_the_earlier_cause() {
        let watch = CrashWatch::new();
        watch.observe("java.util.zip.ZipException: error in opening zip file: broken.jar");
        watch.observe("net.fabricmc.loader.impl.FormattedException: Failed to read mod file");

        assert_eq!(
            watch.take(),
            Some(CrashDiagnosis::CorruptArchive {
                file: Some("broken.jar".to_string()),
            })
        );
    }

    #[test]
    fn a_fabric_recommendation_warning_is_not_a_crash() {
        assert_eq!(diagnose(FABRIC_RECOMMENDS_WARNING), None);
    }

    #[test]
    fn a_healthy_launch_with_warnings_leaves_no_cause_behind() {
        let watch = CrashWatch::new();
        watch.observe("[11:44:35] [main/WARN]: Warnings were found!");
        watch.observe(FABRIC_RECOMMENDS_WARNING);
        watch.observe("[11:44:40] [Render thread/INFO]: Stopping!");

        assert_eq!(watch.take(), None);
    }

    #[test]
    fn a_warning_does_not_steal_a_later_real_cause() {
        let watch = CrashWatch::new();
        watch.observe("[11:44:35] [main/WARN]: Warnings were found!");
        watch.observe(FABRIC_RECOMMENDS_WARNING);
        watch.observe("Caused by: java.lang.OutOfMemoryError: Java heap space");

        assert_eq!(watch.take(), Some(CrashDiagnosis::OutOfMemory));
    }

    #[test]
    fn without_details_the_generic_message_stays() {
        let crash = CrashDiagnosis::ModLoadFailure {
            problems: Vec::new(),
        };

        assert_eq!(crash.title(), "A mod stopped the game from starting");
        assert!(crash.body().starts_with("The mod loader refused to start."));
        assert!(crash.mod_issues().is_empty());
    }

    #[test]
    fn only_mod_load_failures_carry_mod_rows() {
        assert!(CrashDiagnosis::OutOfMemory.mod_issues().is_empty());
    }
}
