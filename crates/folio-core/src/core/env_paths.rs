//! Shared filesystem & binary discovery helpers for local runtimes.

use std::path::{Path, PathBuf};

pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

pub(crate) fn mineru_venv_dir() -> PathBuf {
    home_dir()
        .map(|h| h.join("mineru-venv"))
        .unwrap_or_else(|| PathBuf::from("~/mineru-venv"))
}

pub(crate) fn push_unique_dir(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

pub(crate) fn path_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(p) = std::env::var_os("PATH") {
        std::env::split_paths(&p).for_each(|d| push_unique_dir(&mut dirs, d));
    }
    dirs
}

pub(crate) fn standard_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for d in ["/opt/homebrew/bin", "/usr/local/bin"] {
        push_unique_dir(&mut dirs, PathBuf::from(d));
    }
    if let Some(h) = home_dir() {
        push_unique_dir(&mut dirs, h.join(".local/bin"));
    }
    for d in path_dirs() {
        push_unique_dir(&mut dirs, d);
    }
    dirs
}

pub(crate) fn explicit_bin_env(var: &str) -> Option<PathBuf> {
    std::env::var(var)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            m.is_file() && m.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            m.is_file()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_paths_deduplicates_and_includes_standard_dirs() {
        let mut dirs = Vec::new();
        push_unique_dir(&mut dirs, PathBuf::new());
        push_unique_dir(&mut dirs, PathBuf::from("/opt/homebrew/bin"));
        push_unique_dir(&mut dirs, PathBuf::from("/opt/homebrew/bin"));
        assert_eq!(dirs, vec![PathBuf::from("/opt/homebrew/bin")]);
        let std_dirs = standard_bin_dirs();
        assert!(std_dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(std_dirs.contains(&PathBuf::from("/usr/local/bin")));
    }

    #[cfg(unix)]
    #[test]
    fn is_executable_file_checks_mode_bits() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("folio_env_paths_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("tool");
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_executable_file(&file));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_executable_file(&file));
        let _ = std::fs::remove_dir_all(&root);
    }
}
