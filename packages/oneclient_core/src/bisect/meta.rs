use std::collections::BTreeSet;
use std::path::Path;

pub use oneclient_content::packages::mod_meta::{MAX_NESTED_DEPTH, ModMeta, Ranges, read_mod};

#[derive(Debug, Clone, Default)]
pub struct ClassIndex {
    pub declared: BTreeSet<String>,
    pub referenced: BTreeSet<String>,
}

pub async fn index_classes(path: &Path) -> ClassIndex {
    let mut index = ClassIndex::default();
    let entries = polyio::read_zip_file_entries(path, |name| {
        name.ends_with(".class") || name.ends_with(".jar")
    })
    .await
    .unwrap_or_default();
    index_entries(entries, &mut index, 0).await;
    index
}

async fn index_entries(entries: Vec<(String, Vec<u8>)>, index: &mut ClassIndex, depth: usize) {
    for (name, bytes) in entries {
        if name.ends_with(".class") {
            if let Some((declared, refs)) = parse_class(&bytes) {
                index.declared.insert(declared);
                index.referenced.extend(refs);
            }
        } else if depth < MAX_NESTED_DEPTH
            && let Ok(inner) = polyio::read_zip_bytes_entries(bytes, |name| {
                name.ends_with(".class") || name.ends_with(".jar")
            })
            .await
        {
            Box::pin(index_entries(inner, index, depth + 1)).await;
        }
    }
}

fn parse_class(data: &[u8]) -> Option<(String, Vec<String>)> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Option<&[u8]> {
        let slice = data.get(at..at + n)?;
        at += n;
        Some(slice)
    };
    let u2 = |bytes: &[u8]| -> Option<usize> {
        Some(u16::from_be_bytes(bytes.try_into().ok()?) as usize)
    };
    if take(4)? != [0xCA, 0xFE, 0xBA, 0xBE] {
        return None;
    }
    take(4)?;
    let count = u2(take(2)?)?;
    let mut utf8: Vec<Option<String>> = vec![None; count];
    let mut classes: Vec<(usize, usize)> = Vec::new();
    let mut index = 1;
    while index < count {
        match take(1)?[0] {
            1 => {
                let len = u2(take(2)?)?;
                utf8[index] = Some(String::from_utf8_lossy(take(len)?).into_owned());
            }
            5 | 6 => {
                take(8)?;
                index += 1;
            }
            7 => classes.push((index, u2(take(2)?)?)),
            8 | 16 | 19 | 20 => {
                take(2)?;
            }
            3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => {
                take(4)?;
            }
            15 => {
                take(3)?;
            }
            _ => return None,
        }
        index += 1;
    }
    take(2)?;
    let this = u2(take(2)?)?;
    let name_index = classes.iter().find(|(at, _)| *at == this)?.1;
    let name = utf8.get(name_index)?.clone()?;

    let mut refs = BTreeSet::new();
    for (_, class) in classes {
        if let Some(Some(value)) = utf8.get(class) {
            if value.starts_with('[') {
                descriptor_refs(value, &mut refs);
            } else {
                refs.insert(value.clone());
            }
        }
    }
    for value in utf8.iter().flatten() {
        if value.contains(';')
            && (value.starts_with('(') || value.starts_with('L') || value.starts_with('['))
        {
            descriptor_refs(value, &mut refs);
        }
    }
    refs.remove(&name);
    Some((name, refs.into_iter().collect()))
}

fn descriptor_refs(descriptor: &str, out: &mut BTreeSet<String>) {
    let bytes = descriptor.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'L' {
            let rest = &descriptor[i + 1..];
            if let Some(end) = rest.find(';') {
                let cut = rest[..end].find('<').unwrap_or(end);
                let name = &rest[..cut];
                if !name.is_empty() && !name.contains(['(', ')', ' ']) {
                    out.insert(name.to_string());
                }
                i += 1 + cut;
                continue;
            }
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_files_yield_their_name_and_references() {
        let utf8 = |text: &str| {
            let mut entry = vec![1u8];
            entry.extend((text.len() as u16).to_be_bytes());
            entry.extend(text.as_bytes());
            entry
        };
        let mut class = vec![0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 61, 0, 8];
        class.extend(utf8("com/a/Main"));
        class.extend([7, 0, 1]);
        class.extend(utf8("com/b/Lib"));
        class.extend([7, 0, 3]);
        class.extend([5, 0, 0, 0, 0, 0, 0, 0, 1]);
        class.extend(utf8("(Lcom/c/Arg;)V"));
        class.extend([0, 33, 0, 2]);

        let (name, refs) = parse_class(&class).unwrap();
        assert_eq!(name, "com/a/Main");
        assert_eq!(refs, vec!["com/b/Lib".to_string(), "com/c/Arg".to_string()]);
        assert!(parse_class(&class[..20]).is_none());
    }

    #[test]
    fn descriptors_yield_class_names() {
        let mut refs = BTreeSet::new();
        descriptor_refs("(Lcom/a/B;[Lcom/c/D<Lcom/e/F;>;)V", &mut refs);
        assert!(refs.contains("com/a/B"));
        assert!(refs.contains("com/c/D"));
        assert!(refs.contains("com/e/F"));
    }
}
