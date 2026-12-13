use std::collections::{HashMap, HashSet};

use crate::packages::fabric_version;
use crate::packages::local_manifest::JarModId;

pub struct ModCopy {
    pub hash: String,
    pub bundled: bool,
    pub mod_id: Option<JarModId>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DuplicateMods {
    pub shadowed: HashSet<String>,
    pub outranked: HashSet<String>,
    /// Hash of the copy the loader uses, to the copies it ignores
    pub copies: HashMap<String, Vec<String>>,
}

pub fn shadowed_bundle_copies(mods: &[ModCopy], loader_picks_newer: bool) -> DuplicateMods {
    let mut duplicates = DuplicateMods::default();

    for copy in mods.iter().filter(|copy| copy.bundled) {
        let Some(bundle) = &copy.mod_id else {
            continue;
        };
        let users: Vec<(&str, &JarModId)> = mods
            .iter()
            .filter(|copy| !copy.bundled)
            .filter_map(|copy| Some((copy.hash.as_str(), copy.mod_id.as_ref()?)))
            .filter(|(_, user)| user.id == bundle.id)
            .collect();
        if users.is_empty() {
            continue;
        }

        let user_hashes = users.iter().map(|(hash, _)| (*hash).to_owned());
        if loader_picks_newer && users.iter().all(|(_, user)| is_older(user, bundle)) {
            duplicates.outranked.extend(user_hashes.clone());
            duplicates
                .copies
                .entry(copy.hash.clone())
                .or_default()
                .extend(user_hashes);
        } else {
            duplicates.shadowed.insert(copy.hash.clone());
            let mut user_hashes = user_hashes;
            let used = user_hashes.next().unwrap_or_default();
            let ignored = duplicates.copies.entry(used).or_default();
            ignored.push(copy.hash.clone());
            ignored.extend(user_hashes);
        }
    }

    duplicates
}

fn is_older(user: &JarModId, bundle: &JarModId) -> bool {
    match (&user.version, &bundle.version) {
        (Some(user), Some(bundle)) => fabric_version::compare(user, bundle).is_lt(),
        _ => false,
    }
}
