mod file_content;
pub mod open;
mod register;
pub mod shortcut;

pub use register::{is_registered, register};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

#[must_use]
pub fn scheme() -> &'static str {
    oneclient_common::identity::current().scheme
}

const LAUNCH_HOST: &str = "launch";

const FOLDER: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[must_use]
pub fn launch_url(folder: &str) -> String {
    format!(
        "{}://{LAUNCH_HOST}/{}",
        scheme(),
        utf8_percent_encode(folder, FOLDER)
    )
}

#[must_use]
pub fn parse_launch_url(raw: &str) -> Option<String> {
    let (found, rest) = raw.trim().split_once("://")?;
    if !found.eq_ignore_ascii_case(scheme()) {
        return None;
    }

    let (host, path) = rest.trim_end_matches('/').split_once('/')?;
    if !host.eq_ignore_ascii_case(LAUNCH_HOST) {
        return None;
    }

    let folder = percent_decode_str(path).decode_utf8().ok()?;
    launch_folder(&folder)
}

/// Accepts a single folder name, never a path
#[must_use]
pub fn launch_folder(value: &str) -> Option<String> {
    let folder = value.trim();
    oneclient_common::paths::is_shared_group_name(folder).then(|| folder.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_space_is_encoded_rather_than_left_to_split_the_url() {
        assert!(launch_url("My Pack").ends_with("/My%20Pack"));
    }

    #[test]
    fn punctuation_in_a_folder_name_round_trips() {
        for folder in ["My Pack (1.8.9)", "100%", "zażółć gęślą jaźń"] {
            assert_eq!(
                parse_launch_url(&launch_url(folder)).as_deref(),
                Some(folder),
                "failed for {folder}",
            );
        }
    }

    #[test]
    fn a_trailing_slash_is_tolerated() {
        assert_eq!(
            parse_launch_url(&format!("{}://launch/pack/", scheme())).as_deref(),
            Some("pack"),
        );
    }

    #[test]
    fn the_scheme_and_host_are_matched_case_insensitively() {
        assert_eq!(
            parse_launch_url(&format!("{}://LAUNCH/pack", scheme().to_uppercase())).as_deref(),
            Some("pack"),
        );
    }

    #[test]
    fn a_foreign_url_is_not_ours() {
        assert_eq!(parse_launch_url("https://polyfrost.org/pack"), None);
        assert_eq!(parse_launch_url("file:///etc/passwd"), None);
        assert_eq!(parse_launch_url(""), None);
    }

    #[test]
    fn an_unknown_host_is_refused() {
        assert_eq!(parse_launch_url(&format!("{}://install/pack", scheme())), None);
    }

    #[test]
    fn a_folder_that_could_leave_the_clusters_folder_is_refused() {
        for bad in ["..", "../..", "..%2F..%2Fx", "a%2Fb", "a%5Cb", "%2E%2E%2Fetc"] {
            assert_eq!(
                parse_launch_url(&format!("{}://launch/{bad}", scheme())),
                None,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn an_empty_folder_is_not_a_request() {
        assert_eq!(parse_launch_url(&format!("{}://launch/", scheme())), None);
        assert_eq!(parse_launch_url(&format!("{}://launch/%20", scheme())), None);
        assert_eq!(parse_launch_url(&format!("{}://launch", scheme())), None);
    }
}
