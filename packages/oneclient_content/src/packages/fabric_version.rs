//! Version ordering as Fabric Loader does it, ported from its `VersionParser`,

use std::cmp::Ordering;

struct Semantic<'a> {
    components: Vec<i32>,
    prerelease: Option<&'a str>,
    build: Option<&'a str>,
}

impl Semantic<'_> {
    fn friendly(&self) -> String {
        let mut out = self
            .components
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(".");
        if let Some(prerelease) = self.prerelease {
            out.push('-');
            out.push_str(prerelease);
        }
        if let Some(build) = self.build {
            out.push('+');
            out.push_str(build);
        }
        out
    }
}

fn parse(version: &str) -> Option<Semantic<'_>> {
    let (version, build) = match version.split_once('+') {
        Some((version, build)) => (version, Some(build)),
        None => (version, None),
    };
    let (version, prerelease) = match version.split_once('-') {
        Some((version, prerelease)) => (version, Some(prerelease)),
        None => (version, None),
    };

    if prerelease.is_some_and(|prerelease| !is_dot_separated_id(prerelease)) {
        return None;
    }

    let components = version
        .split('.')
        .map(|component| component.parse::<i32>().ok())
        .collect::<Option<Vec<_>>>()?;

    Some(Semantic {
        components,
        prerelease,
        build,
    })
}

fn is_dot_separated_id(text: &str) -> bool {
    text.is_empty()
        || text.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b == b'-' || b.is_ascii_alphanumeric())
        })
}

fn is_unsigned_integer(text: &str) -> bool {
    text == "0"
        || (!text.is_empty() && !text.starts_with('0') && text.bytes().all(|b| b.is_ascii_digit()))
}

fn compare_strings(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn compare_prereleases(left: &str, right: &str) -> Ordering {
    let mut left = left.split('.').filter(|part| !part.is_empty());
    let mut right = right.split('.').filter(|part| !part.is_empty());

    loop {
        let (a, b) = match (left.next(), right.next()) {
            (Some(a), Some(b)) => (a, b),
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return Ordering::Equal,
        };

        let by_kind = match (is_unsigned_integer(a), is_unsigned_integer(b)) {
            (true, true) => a.len().cmp(&b.len()),
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            (false, false) => Ordering::Equal,
        };
        let ordering = by_kind.then_with(|| compare_strings(a, b));
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
}

#[must_use]
pub fn compare(left: &str, right: &str) -> Ordering {
    let (left, right) = match (parse(left), parse(right)) {
        (Some(left), Some(right)) => (left, right),
        (parsed_left, parsed_right) => {
            let friendly = |parsed: Option<Semantic<'_>>, raw: &str| {
                parsed.map_or_else(|| raw.to_owned(), |semantic| semantic.friendly())
            };
            return compare_strings(&friendly(parsed_left, left), &friendly(parsed_right, right));
        }
    };

    for index in 0..left.components.len().max(right.components.len()) {
        let component =
            |semantic: &Semantic<'_>| semantic.components.get(index).copied().unwrap_or(0);
        let ordering = component(&left).cmp(&component(&right));
        if ordering != Ordering::Equal {
            return ordering;
        }
    }

    match (left.prerelease, right.prerelease) {
        (Some(left), Some(right)) => compare_prereleases(left, right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

#[must_use]
pub fn satisfies(version: &str, predicate: &str) -> bool {
    predicate
        .split_whitespace()
        .all(|term| term_satisfies(version, term))
}

fn term_satisfies(version: &str, term: &str) -> bool {
    if term == "*" {
        return true;
    }
    let (op, target) = [">=", "<=", ">", "<", "=", "~", "^"]
        .into_iter()
        .find_map(|op| term.strip_prefix(op).map(|rest| (op, rest)))
        .unwrap_or(("=", term));
    if target.is_empty() {
        return true;
    }

    let core = target.split(['-', '+']).next().unwrap_or(target);
    let parts: Vec<&str> = core.split('.').collect();
    if let Some(wildcard) = parts
        .iter()
        .position(|part| matches!(*part, "x" | "X" | "*"))
    {
        if op != "=" || wildcard == 0 {
            return true;
        }
        return within(version, &parts[..wildcard].join("."), wildcard - 1);
    }

    let ordering = compare(version, target);
    match op {
        ">=" => ordering.is_ge(),
        "<=" => ordering.is_le(),
        ">" => ordering.is_gt(),
        "<" => ordering.is_lt(),
        "~" => ordering.is_ge() && within(version, core, 1),
        "^" => ordering.is_ge() && within(version, core, 0),
        _ => ordering.is_eq(),
    }
}

fn within(version: &str, base: &str, depth: usize) -> bool {
    let components = |raw: &str| -> Vec<u64> {
        raw.split(['-', '+'])
            .next()
            .unwrap_or(raw)
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    let (version, base) = (components(version), components(base));
    (0..=depth).all(|index| {
        version.get(index).copied().unwrap_or(0) == base.get(index).copied().unwrap_or(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predicates_follow_fabric_rules() {
        for (version, predicate, expected) in [
            ("0.8.15+mc1.21.11", "0.8.15+mc1.21.11", true),
            ("0.8.14+mc1.21.11", "=0.8.15+mc1.21.11", false),
            ("0.8.15+mc1.21.11", "0.8.15-beta.2+mc1.21.11", false),
            ("0.8.15-beta.2+mc1.21.11", "0.8.15-beta.2+mc1.21.11", true),
            ("1.21.11", "=1.21.11", true),
            ("0.20.1", ">=0.20.1", true),
            ("0.19.0", ">=0.20.1", false),
            ("1.5.0", ">=1.0 <2.0", true),
            ("2.0.0", ">=1.0 <2.0", false),
            ("1.2.9", "~1.2.3", true),
            ("1.3.0", "~1.2.3", false),
            ("1.9.0", "^1.2.3", true),
            ("2.0.0", "^1.2.3", false),
            ("1.21.4", "1.21.x", true),
            ("1.20.4", "1.21.x", false),
            ("0.8.15+mc1.21.11", "0.8.*", true),
            ("0.9.0", "0.8.*", false),
            ("1.4.0", "1.x.x", true),
            ("2.0.0", "1.*", false),
            ("anything", "x", true),
            ("anything", "*", true),
        ] {
            assert_eq!(
                satisfies(version, predicate),
                expected,
                "{version} against {predicate}"
            );
        }
    }

    #[test]
    fn versions_order_as_fabric_loader_orders_them() {
        use Ordering::{Equal, Greater, Less};

        for (left, right, expected) in [
            ("0.141.4+1.21.11", "0.141.6+1.21.11", Less),
            ("1.13.12+kotlin.2.4.0", "1.14.1+kotlin.2.4.20", Less),
            ("0.141.10", "0.141.9", Greater),
            ("1.0", "1.0.0", Equal),
            ("1.0.0+a", "1.0.0+b", Equal),
            ("1.0.0-beta.1", "1.0.0", Less),
            ("1.0.0-beta.2", "1.0.0-beta.10", Less),
            ("1.0.0-beta", "1.0.0-beta.1", Less),
            ("1.0.0-1", "1.0.0-alpha", Less),
            (
                "0.4.0-alpha.0.27+1.21.11",
                "0.4.0-alpha.0.3+1.21.11",
                Greater,
            ),
            ("1.01", "1.1", Equal),
            ("1.0.0-", "1.0.0", Less),
            ("1.0.0-", "1.0.0-0", Less),
            ("1.0.0-rc", "1.0.0-rc-1", Less),
            ("1.99999999999", "1.200", Greater),
            ("1..5", "1.0.5", Less),
            ("v1.10", "v1.9", Less),
            ("1.2", "1.2a", Less),
        ] {
            assert_eq!(compare(left, right), expected, "{left} vs {right}");
            assert_eq!(
                compare(right, left),
                expected.reverse(),
                "{right} vs {left}"
            );
        }
    }
}
