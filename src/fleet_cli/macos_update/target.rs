//! An exact macOS product label as printed by Apple's softwareupdate.
use elsecall_contract::failure::Failure;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(in crate::fleet_cli) struct Target {
    pub label: String,
    pub version: String,
    pub build: String,
}

impl FromStr for Target {
    type Err = Failure;
    fn from_str(label: &str) -> Result<Self, Failure> {
        let invalid = || {
            Failure::new(
                "invalid_macos_label",
                "Expected an exact macOS update label with a version and build.",
                "Use a label returned by fleet macos-update plan.",
            )
        };
        let (title, build) = label
            .strip_prefix("macOS ")
            .and_then(|s| s.rsplit_once('-'))
            .ok_or_else(invalid)?;
        let version = title.split(' ').next_back().ok_or_else(invalid)?;
        if label.len() > 160
            || !title
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'.'))
            || !(2..=4).contains(&version.split('.').count())
            || !version
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            || build.is_empty()
            || !build.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(invalid());
        }
        Ok(Self {
            label: label.into(),
            version: version.into(),
            build: build.into(),
        })
    }
}
impl TryFrom<String> for Target {
    type Error = Failure;
    fn try_from(label: String) -> Result<Self, Failure> {
        label.parse()
    }
}
impl From<Target> for String {
    fn from(target: Target) -> Self {
        target.label
    }
}

pub(super) fn offers(output: &str) -> Vec<Target> {
    output
        .lines()
        .filter_map(|line| line.trim().strip_prefix("* Label: ")?.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exact_apple_os_labels_are_candidates() {
        let result = offers(
            "* Label: Safari27.2-27.2\n* Label: macOS Tahoe 26.7.3-25G342\n* Label: macOS 27.2.1-26B131\n",
        );
        assert_eq!(result.len(), 2);
        assert_eq!(result[1].version, "27.2.1");
        assert_eq!(result[1].build, "26B131");
        for bad in [
            "--all",
            "macOS 27..1-26B131",
            "macOS 27.1-26B131\n--all",
            "macOS 27.1-",
        ] {
            assert!(bad.parse::<Target>().is_err());
        }
    }
}
