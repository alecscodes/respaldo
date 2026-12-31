//! What a backup leaves out, as patterns for restic.

use anyhow::{Context, Result};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

const FILE: &str = ".respaldoignore";

/// Reads the `.respaldoignore` at the top of a folder. The rules are those of `.gitignore`, and like there
/// they only count below that folder. For restic a pattern counts everywhere, so the folder is added.
pub fn patterns(folder: &Path) -> Result<Vec<String>> {
    let file = folder.join(FILE);
    match std::fs::read_to_string(&file) {
        Ok(text) => Ok(text.lines().filter_map(|line| pattern(folder, line)).collect()),
        // `folder` can also be a single file.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(vec![]),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", file.display())),
    }
}

fn pattern(folder: &Path, line: &str) -> Option<String> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (not, rule) = line.strip_prefix('!').map_or(("", line), |rule| ("!", rule));
    let rule = rule.trim_end_matches('/');
    if rule.is_empty() {
        return None; // for restic it would mean everything
    }
    // With a slash it is a path from the folder. Without one it is a name anywhere below.
    let anywhere = if rule.contains('/') { "" } else { "**/" };
    let folder = exactly(folder);
    Some(format!("{not}{}/{anywhere}{}", folder.trim_end_matches('/'), rule.trim_start_matches('/')))
}

/// A pattern that only matches this path.
pub fn exactly(path: &Path) -> String {
    // As restic writes it: without a slash at the end or two in a row.
    let path = path.components().collect::<PathBuf>().to_string_lossy().replace('\\', "\\\\");
    ['*', '?', '['].iter().fold(path, |path, special| path.replace(*special, &format!("\\{special}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rules_are_those_of_gitignore() {
        for (line, expected) in [
            ("cache", Some("/a/b/**/cache")),
            ("  cache/ ", Some("/a/b/**/cache")),
            ("/cache", Some("/a/b/cache")),
            ("storage/logs/*.log", Some("/a/b/storage/logs/*.log")),
            ("**/tmp/x", Some("/a/b/**/tmp/x")),
            ("!keep.log", Some("!/a/b/**/keep.log")),
            ("# a comment", None),
            ("", None),
            ("/", None),
            ("!/", None),
        ] {
            assert_eq!(pattern(Path::new("/a//b/"), line).as_deref(), expected, "{line:?}");
        }
        assert_eq!(pattern(Path::new("/"), "/tmp").unwrap(), "/tmp");
    }

    #[test]
    fn special_characters_in_a_path_match_only_themselves() {
        assert_eq!(exactly(Path::new("/a/b[1]*?\\.db/")), r"/a/b\[1]\*\?\\.db");
    }
}
