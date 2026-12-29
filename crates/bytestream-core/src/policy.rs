//! Decides what happens when the target of a transfer already exists.

use serde::{Deserialize, Serialize};

/// What to do with an existing target file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictPolicy {
    /// Always replace the target.
    Overwrite,
    /// Replace the target only if the source is newer.
    OverwriteIfNewer,
    /// Replace the target only if size differs or the source is newer.
    OverwriteIfDifferent,
    /// Continue an incomplete file, skip a complete one.
    #[default]
    Resume,
    /// Keep both by choosing a new name.
    Rename,
    /// Never touch an existing file.
    Skip,
}

/// The properties of a file that matter for the decision.
#[derive(Debug, Clone, Copy, Default)]
pub struct FileFacts {
    pub size: Option<u64>,
    /// Seconds since the Unix epoch.
    pub modified: Option<i64>,
}

/// Result of applying a [`ConflictPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Write the file from the beginning.
    Write,
    /// Append to the existing file, starting at this offset.
    ResumeAt(u64),
    /// Write to a new, unused name.
    Rename,
    /// Leave the target alone.
    Skip,
}

/// Applies `policy` to a source and an existing target file.
pub fn decide(policy: ConflictPolicy, source: FileFacts, target: FileFacts) -> Decision {
    // Servers often report times rounded to minutes or seconds; two seconds of
    // tolerance (the resolution of FAT file systems) avoid needless transfers.
    // An unknown time counts as "newer": copying once too often is harmless,
    // silently keeping an outdated file is not.
    let newer = match (source.modified, target.modified) {
        (Some(source), Some(target)) => source > target + 2,
        _ => true,
    };
    let write_if = |condition| if condition { Decision::Write } else { Decision::Skip };
    match policy {
        ConflictPolicy::Overwrite => Decision::Write,
        ConflictPolicy::Skip => Decision::Skip,
        ConflictPolicy::Rename => Decision::Rename,
        ConflictPolicy::OverwriteIfNewer => write_if(newer),
        ConflictPolicy::OverwriteIfDifferent => {
            write_if(source.size.is_none() || source.size != target.size || newer)
        }
        ConflictPolicy::Resume => match (source.size, target.size) {
            (Some(source), Some(target)) if source == target => Decision::Skip,
            (Some(source), Some(target)) if target > 0 && target < source => {
                Decision::ResumeAt(target)
            }
            _ => Decision::Write,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(size: u64, modified: i64) -> FileFacts {
        FileFacts { size: Some(size), modified: Some(modified) }
    }

    #[test]
    fn resume_continues_only_shorter_files() {
        let decide = |s, t| decide(ConflictPolicy::Resume, facts(s, 0), facts(t, 0));
        assert_eq!(decide(10, 4), Decision::ResumeAt(4));
        assert_eq!(decide(10, 10), Decision::Skip);
        assert_eq!(decide(10, 0), Decision::Write);
        assert_eq!(decide(10, 12), Decision::Write);
    }

    #[test]
    fn newer_uses_a_small_tolerance() {
        let decide = |s, t| decide(ConflictPolicy::OverwriteIfNewer, facts(1, s), facts(1, t));
        assert_eq!(decide(100, 99), Decision::Skip);
        assert_eq!(decide(103, 100), Decision::Write);
        assert_eq!(decide(90, 100), Decision::Skip);
    }

    #[test]
    fn different_checks_size_and_time() {
        let policy = ConflictPolicy::OverwriteIfDifferent;
        assert_eq!(decide(policy, facts(1, 5), facts(2, 5)), Decision::Write);
        assert_eq!(decide(policy, facts(2, 5), facts(2, 5)), Decision::Skip);
        assert_eq!(decide(policy, facts(2, 50), facts(2, 5)), Decision::Write);
    }
}
