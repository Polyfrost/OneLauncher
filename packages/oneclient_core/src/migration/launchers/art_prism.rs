//! Prism, MultiMC and PolyMC keep the icons that come with them inside the
//! program itself, as Qt resources: a tree of folders and files, a table of
//! their names, and their contents. The program doesn't say where in it
//! those three are, so each is found by what it has to look like

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::ExternalLauncher;
use super::art::keep;

const MAX_PROGRAM_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ICON_BYTES: u64 = 2 * 1024 * 1024;
/// A tree entry: name, flags, two numbers and a date
const NODE: usize = 22;
const COMPRESSED: u16 = 1;
const FOLDER: u16 = 2;
/// The icon's folders, best first
const SIZES: [&str; 4] = ["scalable", "128x128", "50x50", "32x32"];

/// The program's own icons by name (`grass`, `steve_legacy`), copied into
/// `cache`
pub(super) async fn icons(
    launcher: ExternalLauncher,
    root: &Path,
    cache: &Path,
) -> HashMap<String, PathBuf> {
    for program in programs(launcher, root) {
        let Ok(meta) = tokio::fs::metadata(&program).await else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_PROGRAM_BYTES {
            continue;
        }
        // Read again only when the program changes
        let written = super::modified_secs(&program).await.unwrap_or(0);
        let dir = cache.join(format!("{}-{written}", meta.len()));
        let kept = kept(&dir).await;
        if !kept.is_empty() {
            return kept;
        }
        let Ok(bytes) = polyio::read(&program).await else {
            continue;
        };
        let found = tokio::task::spawn_blocking(move || read(&bytes))
            .await
            .unwrap_or_default();
        let mut icons = HashMap::new();
        for (name, (extension, bytes)) in found {
            let out = dir.join(format!("{name}.{extension}"));
            if keep(&out, bytes).await.is_some() {
                icons.insert(name, out);
            }
        }
        if !icons.is_empty() {
            return icons;
        }
    }
    HashMap::new()
}

async fn kept(dir: &Path) -> HashMap<String, PathBuf> {
    let mut icons = HashMap::new();
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return icons;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if let Some(name) = path.file_stem() {
            icons.insert(name.to_string_lossy().to_string(), path);
        }
    }
    icons
}

/// Where the program can be: beside a portable install's data, or where its
/// installer puts it
fn programs(launcher: ExternalLauncher, root: &Path) -> Vec<PathBuf> {
    let (program, folder) = match launcher {
        ExternalLauncher::MultiMc => ("MultiMC", "MultiMC"),
        ExternalLauncher::PolyMc => ("polymc", "PolyMC"),
        _ => ("prismlauncher", "PrismLauncher"),
    };
    let file = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    let mut dirs = vec![root.to_path_buf(), root.join("bin")];
    #[cfg(target_os = "windows")]
    {
        if let Some(base) = directories::BaseDirs::new() {
            dirs.push(base.data_local_dir().join("Programs").join(folder));
        }
        for var in ["ProgramFiles", "ProgramFiles(x86)"] {
            dirs.extend(super::env_dir(var).map(|dir| dir.join(folder)));
        }
    }
    #[cfg(target_os = "macos")]
    for name in [folder, "Prism Launcher"] {
        dirs.push(PathBuf::from(format!(
            "/Applications/{name}.app/Contents/MacOS"
        )));
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = folder;
        dirs.extend(["/usr/bin", "/usr/local/bin", "/opt/prismlauncher/bin"].map(PathBuf::from));
    }
    dirs.into_iter().map(|dir| dir.join(&file)).collect()
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn index_at(b: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32_at(b, at)?).ok()
}

/// Qt's hash of a resource's name
fn hash(name: &str) -> u32 {
    name.encode_utf16().fold(0u32, |h, c| {
        let h = (h << 4).wrapping_add(u32::from(c));
        (h ^ ((h & 0xf000_0000) >> 23)) & 0x0fff_ffff
    })
}

/// An entry of the name table: its length, hash and letters
fn name_entry(name: &str) -> Vec<u8> {
    let letters: Vec<u16> = name.encode_utf16().collect();
    let mut entry = (letters.len() as u16).to_be_bytes().to_vec();
    entry.extend(hash(name).to_be_bytes());
    entry.extend(letters.iter().flat_map(|c| c.to_be_bytes()));
    entry
}

fn name_at(b: &[u8], at: usize) -> Option<String> {
    let length = usize::from(u16_at(b, at)?);
    if !(1..200).contains(&length) {
        return None;
    }
    let letters: Vec<u16> = b
        .get(at + 6..at + 6 + 2 * length)?
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    let name = String::from_utf16(&letters).ok()?;
    (u32_at(b, at + 2)? == hash(&name)).then_some(name)
}

/// A file in the tree: its path, whether it is compressed, where its
/// contents start among all contents
type File = (String, bool, usize);

/// Every file under the folder at `node`, or `None` when this isn't a tree
fn walk(
    b: &[u8],
    tree: usize,
    names: usize,
    node: usize,
    path: &str,
    depth: usize,
    files: &mut Vec<File>,
) -> Option<()> {
    let at = tree.checked_add(node.checked_mul(NODE)?)?;
    let flags = u16_at(b, at + 4)?;
    if flags & FOLDER == 0 {
        // Only what is stored plainly or with zlib can be read
        if flags & !COMPRESSED == 0 {
            files.push((
                path.to_string(),
                flags & COMPRESSED != 0,
                index_at(b, at + 10)?,
            ));
        }
        return Some(());
    }
    let (count, first) = (index_at(b, at + 6)?, index_at(b, at + 10)?);
    // Children always come after their folder
    if depth > 8 || count > 4000 || first <= node || files.len() > 20_000 {
        return None;
    }
    for child in first..first.checked_add(count)? {
        let name = index_at(b, tree.checked_add(child.checked_mul(NODE)?)?)?;
        let name = name_at(b, names.checked_add(name)?)?;
        walk(
            b,
            tree,
            names,
            child,
            &format!("{path}/{name}"),
            depth + 1,
            files,
        )?;
    }
    Some(())
}

fn find_all<'a>(b: &'a [u8], what: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let first = what.first().copied();
    b.iter()
        .enumerate()
        .filter(move |(_, byte)| Some(**byte) == first)
        .map(|(at, _)| at)
        .filter(move |at| b[*at..].starts_with(what))
}

/// The name table's start: the entries before a known one chain up to it
fn names_start(b: &[u8], known: usize) -> usize {
    let mut start = known;
    for at in (known.saturating_sub(8192)..known).rev() {
        if (known - at).is_multiple_of(2)
            && let Some(name) = name_at(b, at)
            && at + 6 + 2 * name.encode_utf16().count() == start
        {
            start = at;
        }
    }
    start
}

/// Where the contents start: each is its length and then that many bytes,
/// so the distances between them have to be their lengths
fn contents_start(b: &[u8], files: &[File]) -> Option<usize> {
    let mut starts: Vec<usize> = files.iter().map(|f| f.2).collect();
    starts.sort_unstable();
    starts.dedup();
    let gaps: Vec<(usize, usize)> = starts
        .windows(2)
        .filter_map(|w| Some((w[0], (w[1] - w[0]).checked_sub(4)?)))
        .collect();
    let (at, length) = *gaps.iter().max_by_key(|g| g.1)?;
    let length = u32::try_from(length).ok()?.to_be_bytes();
    find_all(b, &length)
        .filter_map(|found| found.checked_sub(at))
        .find(|start| {
            gaps.iter()
                .all(|(at, length)| index_at(b, start + at) == Some(*length))
        })
}

/// The instance icons in a program, by name, as (extension, contents)
fn read(b: &[u8]) -> HashMap<String, (&'static str, Vec<u8>)> {
    let mut icons = HashMap::new();
    let Some(known) = find_all(b, &name_entry("instances")).next() else {
        return icons;
    };
    let names = names_start(b, known);

    // The root folder: no name, its children right after it, no date
    let mut files: Vec<File> = Vec::new();
    for at in find_all(b, &[0, 0, 0, 0, 0, 2, 0, 0, 0]) {
        if b.get(at + 10..at + NODE) != Some(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]) {
            continue;
        }
        let mut found = Vec::new();
        if walk(b, at, names, 0, "", 0, &mut found).is_some() && found.len() > files.len() {
            files = found;
        }
    }
    let Some(contents) = contents_start(b, &files) else {
        return icons;
    };

    for size in SIZES {
        let folder = format!("/{size}/instances/");
        for (path, compressed, start) in &files {
            let Some((_, file)) = path.split_once(&folder) else {
                continue;
            };
            let Some((name, extension)) = file.rsplit_once('.') else {
                continue;
            };
            let extension = match extension {
                "svg" => "svg",
                "png" => "png",
                _ => continue,
            };
            let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
            if name.is_empty() || !name.bytes().all(plain) || icons.contains_key(name) {
                continue;
            }
            if let Some(bytes) = content(b, contents + start, *compressed) {
                let bytes = if extension == "svg" {
                    plain_colours(bytes)
                } else {
                    bytes
                };
                icons.insert(name.to_string(), (extension, bytes));
            }
        }
    }
    icons
}

fn content(b: &[u8], at: usize, compressed: bool) -> Option<Vec<u8>> {
    let length = index_at(b, at)?;
    let stored = b.get(at + 4..(at + 4).checked_add(length)?)?;
    if !compressed {
        return (length as u64 <= MAX_ICON_BYTES).then(|| stored.to_vec());
    }
    // Its size comes before the zlib stream
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(stored.get(4..)?)
        .take(MAX_ICON_BYTES)
        .read_to_end(&mut out)
        .ok()?;
    (out.len() == index_at(stored, 0)?).then_some(out)
}

/// The launcher's drawing doesn't read style sheets, which some icons have
/// their colours in: those are written on the shapes instead
fn plain_colours(svg: Vec<u8>) -> Vec<u8> {
    let Ok(text) = String::from_utf8(svg) else {
        return Vec::new();
    };
    let text = text.trim_start_matches('\u{feff}').to_string();
    let sheet = text
        .find("<style")
        .and_then(|start| Some((start, start + text[start..].find("</style>")? + 8)));
    let Some((start, end)) = sheet else {
        return text.into_bytes();
    };
    let mut plain = format!("{}{}", &text[..start], &text[end..]);
    for rule in text[start..end].split('}') {
        if let Some((class, style)) = rule.split_once('{')
            && let Some((_, class)) = class.rsplit_once('.')
            && let Some(colour) = style.trim().strip_prefix("fill:")
        {
            let colour = colour.trim_end_matches(';');
            plain = plain.replace(
                &format!("class=\"{}\"", class.trim()),
                &format!("fill=\"{colour}\""),
            );
        }
    }
    plain.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A program with `icons/<size>/instances/<file>` resources in it
    fn program(files: &[(&str, &str, &[u8], bool)]) -> Vec<u8> {
        let mut names: Vec<u8> = Vec::new();
        let mut name = |text: &str| {
            let at = names.len() as u32;
            names.extend(name_entry(text));
            at
        };
        let node = |name: u32, flags: u16, a: u32, b: u32| {
            let mut n = name.to_be_bytes().to_vec();
            n.extend(flags.to_be_bytes());
            n.extend(a.to_be_bytes());
            n.extend(b.to_be_bytes());
            n.extend([0; 8]);
            n
        };
        let sizes = files.len() as u32;
        let mut tree = node(0, FOLDER, 1, 1);
        tree.extend(node(name("icons"), FOLDER, sizes, 2));
        for (i, (size, ..)) in files.iter().enumerate() {
            tree.extend(node(name(size), FOLDER, 1, 2 + sizes + i as u32));
        }
        for i in 0..sizes {
            tree.extend(node(name("instances"), FOLDER, 1, 2 + 2 * sizes + i));
        }
        let mut contents: Vec<u8> = Vec::new();
        for (_, file, bytes, compress) in files {
            let mut stored = bytes.to_vec();
            if *compress {
                let mut zlib =
                    flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
                zlib.write_all(bytes).unwrap();
                stored = (bytes.len() as u32).to_be_bytes().to_vec();
                stored.extend(zlib.finish().unwrap());
            }
            let flags = if *compress { COMPRESSED } else { 0 };
            tree.extend(node(name(file), flags, 0, contents.len() as u32));
            contents.extend((stored.len() as u32).to_be_bytes());
            contents.extend(stored);
        }
        let pad = [0x90u8; 37];
        [&pad[..], &tree, &pad, &names, &pad, &contents, &pad].concat()
    }

    #[test]
    fn icons_are_read_out_of_a_program() {
        let svg = b"<svg><rect/></svg>".repeat(20);
        let found = read(&program(&[
            ("32x32", "steve.png", b"small", false),
            ("scalable", "grass.svg", &svg, true),
            ("128x128", "steve.png", b"a larger picture", false),
            ("50x50", "../../evil.png", b"outside", false),
        ]));
        assert_eq!(found["grass"], ("svg", svg));
        // The largest of the two, and never a path
        assert_eq!(found["steve"].1, b"a larger picture");
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn what_is_not_a_program_has_no_icons() {
        assert!(read(b"").is_empty());
        assert!(read(&[0; 4096]).is_empty());
        assert!(read(&name_entry("instances")).is_empty());
        // Cut short anywhere, it is refused rather than read past its end
        let whole = program(&[
            ("scalable", "grass.svg", b"<svg/>", true),
            ("32x32", "a.png", b"12345", false),
        ]);
        for end in 0..whole.len() {
            read(&whole[..end]);
        }
    }

    #[test]
    fn style_sheets_are_written_on_the_shapes() {
        let svg = b"\xef\xbb\xbf<svg><style id=\"s\">.a{fill:#f00;}.b{fill:#0f0}</style><p class=\"a\"/><p class=\"b\"/></svg>";
        assert_eq!(
            String::from_utf8(plain_colours(svg.to_vec())).unwrap(),
            "<svg><p fill=\"#f00\"/><p fill=\"#0f0\"/></svg>"
        );
    }
}
