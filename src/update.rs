//! Updates published by zoo-release: which release to offer, and swapping the
//! downloaded executable in for the running one. The rules themselves (what
//! `latest.json` says, when to check, when to show the banner, signatures)
//! come from `zoo_update`.

use crate::Result;
use std::path::{Path, PathBuf};
use zoo_update::{Manifest, PlatformAsset, Version, current_platform};

pub const REPOSITORY: &str = "zoosewu/z-overlay";

/// This build's version. A test build (`0.2.0-test.1`) counts as its base version.
pub fn current_version() -> Version {
    let part = |value: &str| value.parse().expect("the crate version is numeric");
    Version::new(
        part(env!("CARGO_PKG_VERSION_MAJOR")),
        part(env!("CARGO_PKG_VERSION_MINOR")),
        part(env!("CARGO_PKG_VERSION_PATCH")),
    )
}

/// Why a release cannot be downloaded and installed from inside the app.
#[derive(Clone, Debug, PartialEq)]
pub enum Unavailable {
    /// Not newer than this build: updates never go back.
    NotNewer,
    /// Nothing for this platform; the release page is the way to get it.
    NoAsset,
    /// The download is not one of this repository's releases.
    Elsewhere(String),
}

/// The file to download for this platform, if the release may be installed.
pub fn installable(
    manifest: &Manifest,
    current: Version,
) -> std::result::Result<&PlatformAsset, Unavailable> {
    if manifest.version().is_none_or(|version| version <= current) {
        return Err(Unavailable::NotNewer);
    }
    let asset = manifest
        .asset(current_platform())
        .ok_or(Unavailable::NoAsset)?;
    asset
        .check_url(REPOSITORY)
        .map_err(|_| Unavailable::Elsewhere(asset.url.clone()))?;
    Ok(asset)
}

/// Where a verified download waits until it replaces the executable.
pub fn pending_executable(executable: &Path) -> PathBuf {
    executable.with_extension("exe.new")
}

/// Where the replaced executable is kept until the next start removes it.
pub fn old_executable(executable: &Path) -> PathBuf {
    executable.with_extension("exe.old")
}

/// Puts the pending download in place of `executable`. Windows lets a running
/// executable be renamed but not overwritten, so the current one is moved aside.
pub fn install_pending(executable: &Path) -> Result<()> {
    let new = pending_executable(executable);
    let old = old_executable(executable);
    match std::fs::remove_file(&old) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    std::fs::rename(executable, &old)?;
    if let Err(error) = std::fs::rename(&new, executable) {
        // Put the running version back so the folder still has an executable.
        let _ = std::fs::rename(&old, executable);
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(version: &str, url: &str) -> Manifest {
        Manifest::parse(&format!(
            r#"{{"version":"{version}","platforms":{{"{}":{{"url":"{url}","signature":"x"}}}}}}"#,
            current_platform()
        ))
        .unwrap()
    }

    const URL: &str = "https://github.com/zoosewu/z-overlay/releases/download/v0.3.0/z-overlay.exe";

    #[test]
    fn the_current_version_is_the_crate_version() {
        let version = current_version().to_string();
        assert!(env!("CARGO_PKG_VERSION").starts_with(&version));
    }

    #[test]
    fn only_a_newer_release_from_this_repository_is_installed() {
        let current = Version::new(0, 2, 0);
        assert_eq!(
            installable(&manifest("0.3.0", URL), current).unwrap().url,
            URL
        );
        assert_eq!(
            installable(&manifest("0.2.0", URL), current),
            Err(Unavailable::NotNewer)
        );
        assert_eq!(
            installable(&manifest("0.1.9", URL), current),
            Err(Unavailable::NotNewer)
        );
        assert_eq!(
            installable(&manifest("0.3.0-rc.1", URL), current),
            Err(Unavailable::NotNewer)
        );
        let elsewhere = "https://example.com/z-overlay.exe";
        assert_eq!(
            installable(&manifest("0.3.0", elsewhere), current),
            Err(Unavailable::Elsewhere(elsewhere.into()))
        );
        let empty = Manifest::parse(r#"{"version":"0.3.0"}"#).unwrap();
        assert_eq!(installable(&empty, current), Err(Unavailable::NoAsset));
    }

    #[test]
    fn installing_keeps_the_old_executable_aside() {
        let dir = std::env::temp_dir().join(format!("z-overlay-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let executable = dir.join("z-overlay.exe");
        std::fs::write(&executable, b"one").unwrap();

        std::fs::write(pending_executable(&executable), b"two").unwrap();
        install_pending(&executable).unwrap();
        assert_eq!(std::fs::read(&executable).unwrap(), b"two");
        assert_eq!(std::fs::read(old_executable(&executable)).unwrap(), b"one");
        assert!(!pending_executable(&executable).exists());

        // A leftover from the previous update is replaced.
        std::fs::write(pending_executable(&executable), b"three").unwrap();
        install_pending(&executable).unwrap();
        assert_eq!(std::fs::read(&executable).unwrap(), b"three");
        assert_eq!(std::fs::read(old_executable(&executable)).unwrap(), b"two");

        // Without a download nothing changes.
        assert!(install_pending(&executable).is_err());
        assert_eq!(std::fs::read(&executable).unwrap(), b"three");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
