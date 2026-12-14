//! Where rn keeps things: the XDG base directories, each with an `rn`
//! folder.

use std::path::PathBuf;

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/".into())
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(fallback))
        .join("rn")
}

/// `$XDG_CONFIG_HOME/rn`: config.toml.
pub fn config() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}

/// `$XDG_CACHE_HOME/rn`: the file index; anything that can be rebuilt.
pub fn cache() -> PathBuf {
    xdg("XDG_CACHE_HOME", ".cache")
}

/// `$XDG_DATA_HOME/rn`: the clipboard history.
pub fn data() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share")
}

/// `$XDG_STATE_HOME/rn`: what rn keeps between runs, such as whether the
/// clipboard history is paused.
pub fn state() -> PathBuf {
    xdg("XDG_STATE_HOME", ".local/state")
}

/// `$XDG_RUNTIME_DIR`: the socket and its lock.
pub fn runtime() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(private_temp)
}

/// Without `$XDG_RUNTIME_DIR`: a folder of the user's own in the shared
/// temporary directory, so another user cannot take the socket or its lock
/// first; the cache folder when that folder is someone else's.
fn private_temp() -> PathBuf {
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let dir = std::env::temp_dir().join(format!("rn-{uid}"));
    if private(&dir, uid) {
        return dir;
    }
    let cache = cache();
    let _ = std::fs::create_dir_all(&cache);
    cache
}

/// Creates `dir` for `uid` alone, or whether the one there is: a real
/// folder, not a link, that only `uid` can enter.
fn private(dir: &std::path::Path, uid: u32) -> bool {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let _ = std::fs::DirBuilder::new().mode(0o700).create(dir);
    std::fs::symlink_metadata(dir)
        .is_ok_and(|m| m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0)
}

/// `~` and `~/…` expanded to the home directory.
pub fn expand(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => home(),
        Some(rest) if rest.starts_with('/') => home().join(&rest[1..]),
        _ => PathBuf::from(path),
    }
}

/// `path` with the home directory shown as `~`.
pub fn tilde(path: &str) -> String {
    let home = home();
    let home = home.to_string_lossy();
    match path.strip_prefix(home.as_ref()) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_a_folder_of_the_users_own_is_private() {
        // SAFETY: getuid cannot fail.
        let uid = unsafe { libc::getuid() };
        let base = std::env::temp_dir().join(format!("rn-private-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let dir = base.join("run");
        assert!(private(&dir, uid));
        assert!(!private(&dir, uid + 1));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!private(&dir, uid));
        let link = base.join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(!private(&link, uid));
        std::fs::remove_dir_all(base).unwrap();
    }
}
