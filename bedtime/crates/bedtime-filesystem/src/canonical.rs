//! Canonical paths as people write them. `std::fs::canonicalize` gives
//! Windows' verbatim form (`\\?\C:\Users\…`), which then showed in every
//! path bEd shows (a workspace's root, and all made from it). Every
//! canonical path goes through here, so paths still compare equal.

use std::{
    io,
    path::{Path, PathBuf},
};

/// `path` canonicalized, without the verbatim prefix where the path means
/// the same without it.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).map(simplified)
}

/// `path` without Windows' verbatim prefix (`\\?\C:\a` is `C:\a`,
/// `\\?\UNC\server\share` is `\\server\share`), unless it needs it: a
/// part that's a reserved name (`NUL`) or ends in a dot or space. Rust's
/// own file functions add the prefix back for paths too long without it.
pub fn simplified(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path;
    };
    let plain = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        let drive = rest.as_bytes();
        if drive.len() < 2 || !drive[0].is_ascii_alphabetic() || drive[1] != b':' {
            return path;
        }
        rest.to_owned()
    } else {
        return path;
    };
    let needs_verbatim = plain.split('\\').skip(1).any(|part| {
        let stem = part.split('.').next().unwrap_or(part).to_ascii_uppercase();
        part.ends_with('.')
            || part.ends_with(' ')
            || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.as_bytes()[3].is_ascii_digit())
    });
    if needs_verbatim { path } else { PathBuf::from(plain) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verbatim_prefix_goes_where_the_path_means_the_same_without_it() {
        let plain = |text: &str| simplified(PathBuf::from(text)).to_string_lossy().into_owned();
        assert_eq!(plain(r"\\?\C:\Users\me\bEd"), r"C:\Users\me\bEd");
        assert_eq!(plain(r"\\?\UNC\server\share\a"), r"\\server\share\a");
        assert_eq!(plain(r"C:\plain"), r"C:\plain");
        assert_eq!(plain(r"\\?\C:\a\NUL"), r"\\?\C:\a\NUL");
        assert_eq!(plain(r"\\?\C:\a\trailing."), r"\\?\C:\a\trailing.");
        assert_eq!(plain(r"\\?\Volume{x}\a"), r"\\?\Volume{x}\a");
    }
}
