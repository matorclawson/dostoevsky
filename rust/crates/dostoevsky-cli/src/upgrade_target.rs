//! Fixed-repository and stable-version boundary for a future upgrade helper.
//!
//! Parsing a target does not authenticate a release, authorize an operator, or
//! perform an upgrade. Callers must use independently verified release metadata.

/// The only release repository accepted by the Dostoevsky upgrade path.
pub const GOLDEN_REPOSITORY: &str = "rodriveracom/dostoevsky";

/// A stable release tag, restricted to `vMAJOR.MINOR.PATCH` with no leading zeros.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StableVersion {
    major: u64,
    minor: u64,
    patch: u64,
}

impl StableVersion {
    /// Refuse prereleases, build metadata, whitespace, aliases and overflowing fields.
    pub fn from_tag(tag: &str) -> Option<Self> {
        if tag.len() > 64 {
            return None;
        }
        let mut fields = tag.strip_prefix('v')?.split('.');
        fn field(value: Option<&str>) -> Option<u64> {
            let value = value?;
            if value.is_empty()
                || (value.len() > 1 && value.starts_with('0'))
                || !value.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            value.parse().ok()
        }
        let version = Self {
            major: field(fields.next())?,
            minor: field(fields.next())?,
            patch: field(fields.next())?,
        };
        if fields.next().is_some() {
            return None;
        }
        Some(version)
    }

    /// Upgrades must move strictly forward; equality and downgrade need separate policy.
    pub fn is_newer_than(self, current: Self) -> bool {
        self > current
    }
}

#[cfg(test)]
mod tests {
    use super::{StableVersion, GOLDEN_REPOSITORY};

    #[test]
    fn accepts_only_unambiguous_stable_tags() {
        crate::testing::limit();
        for tag in ["v0.6.0", "v1.2.3", "v18446744073709551615.0.0"] {
            assert!(StableVersion::from_tag(tag).is_some(), "{tag}");
        }
        for tag in [
            "",
            "latest",
            "0.6.0",
            "v+1.2.3",
            "v01.2.3",
            "v1.02.3",
            "v1.2.03",
            "v1.2",
            "v1.2.3.4",
            "v1.2.3-rc1",
            "v1.2.3+build",
            "v1.2.3\n",
            "v1.2.٣",
            "v18446744073709551616.0.0",
            "v1.2.3/../../other",
        ] {
            assert!(StableVersion::from_tag(tag).is_none(), "{tag}");
        }
    }

    #[test]
    fn refuses_long_tags_and_pins_repository_constant() {
        crate::testing::limit();
        let tag = format!("v{}.1.1", "1".repeat(60));
        assert_eq!(tag.len(), 65);
        assert!(StableVersion::from_tag(&tag).is_none());
        assert_eq!(GOLDEN_REPOSITORY, "rodriveracom/dostoevsky");
    }

    #[test]
    fn compares_numeric_versions_and_refuses_equal_or_older() {
        crate::testing::limit();
        let current = StableVersion::from_tag("v1.9.9").unwrap();
        assert!(StableVersion::from_tag("v1.10.0").unwrap().is_newer_than(current));
        assert!(StableVersion::from_tag("v2.0.0").unwrap().is_newer_than(current));
        assert!(!current.is_newer_than(current));
        assert!(!StableVersion::from_tag("v1.9.8").unwrap().is_newer_than(current));
    }
}
