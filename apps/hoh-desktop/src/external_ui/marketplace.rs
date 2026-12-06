use super::{MarketplaceListing, MarketplaceRelease, PagePlugin, linux};
use linux::InstallMode;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::Path};

const REPOSITORY: &str = "https://api.github.com/repos/alexandrie-dev/ah-plugins/contents";
const CATALOG_URL: &str = "https://api.github.com/repos/alexandrie-dev/ah-plugins/contents/marketplace.json?ref=marketplace";
const CATALOG_MAX: u64 = 256 * 1024;
const COVER_MAX: u64 = 1024 * 1024;

fn valid_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn valid_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|hash| valid_hex(hash, 64))
}

fn read_listings(
    download: &mut impl FnMut(&str, u64) -> Result<Vec<u8>, String>,
) -> Result<Vec<MarketplaceListing>, String> {
    let bytes = download(CATALOG_URL, CATALOG_MAX).map_err(
        |_| "Could not check the Marketplace on GitHub. Try again when GitHub is reachable.",
    )?;
    let invalid = "The published Marketplace catalog is invalid.";
    let listings: Vec<MarketplaceListing> = serde_json::from_slice(&bytes).map_err(|_| invalid)?;
    let mut ids = HashSet::new();
    for item in &listings {
        if !linux::valid_id(&item.id)
            || !ids.insert(&item.id)
            || item.name.trim().is_empty()
            || semver::Version::parse(&item.version).is_err()
            || !valid_hex(&item.commit, 40)
            || !valid_digest(&item.digest)
            || !item
                .previous_digests
                .iter()
                .all(|old| valid_digest(old) && old != &item.digest)
        {
            return Err(invalid.into());
        }
    }
    Ok(listings)
}

pub(super) fn list() -> Result<Vec<MarketplaceListing>, String> {
    read_listings(&mut |url, limit| {
        crate::auto_update::download_github_plugin_file(url, limit, &mut None)
    })
}

pub(super) fn cover(id: &str) -> Result<Vec<u8>, String> {
    read_cover(id, |url, limit| {
        crate::auto_update::download_github_plugin_file(url, limit, &mut None)
    })
}

fn read_cover(
    id: &str,
    download: impl FnOnce(&str, u64) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    if !linux::valid_id(id) {
        return Err("The Marketplace plugin ID is invalid.".into());
    }
    let url = format!("{REPOSITORY}/{id}/marketplace-cover.webp?ref=marketplace");
    let bytes = download(&url, COVER_MAX)?;
    if !bytes.starts_with(b"RIFF") || bytes.get(8..12) != Some(b"WEBP") {
        return Err("The Marketplace cover is not a WebP image.".into());
    }
    Ok(bytes)
}

pub(super) fn install(
    profile: &Path,
    release: &MarketplaceRelease,
    installed_digest: Option<&str>,
    repair_rejected: bool,
    approved_permissions: &[String],
) -> Result<PagePlugin, String> {
    let mut token = None;
    install_with(
        profile,
        release,
        installed_digest,
        repair_rejected,
        approved_permissions,
        |url, limit| crate::auto_update::download_github_plugin_file(url, limit, &mut token),
    )
}

fn install_with(
    profile: &Path,
    release: &MarketplaceRelease,
    installed_digest: Option<&str>,
    repair_rejected: bool,
    approved_permissions: &[String],
    mut download: impl FnMut(&str, u64) -> Result<Vec<u8>, String>,
) -> Result<PagePlugin, String> {
    // Re-read the publication at click time so withdrawn or changed releases cannot be installed.
    let listing = read_listings(&mut download)?
        .into_iter()
        .find(|listing| listing.id == release.id)
        .ok_or("This plugin is no longer in the Marketplace. Check for updates.")?;
    if listing.version != release.version
        || listing.commit != release.commit
        || listing.digest != release.digest
        || listing.permissions != release.permissions
    {
        return Err("The Marketplace release changed. Refresh the catalog and review the current version and permissions.".into());
    }
    let mode = if repair_rejected {
        if installed_digest.is_some() {
            return Err("Refresh Plugins before repairing this unavailable package.".into());
        }
        InstallMode::RepairRejected {
            approved_permissions,
        }
    } else {
        match installed_digest {
            Some(installed_digest)
                if listing
                    .previous_digests
                    .iter()
                    .any(|digest| digest == installed_digest) =>
            {
                InstallMode::UpdateMarketplace { installed_digest }
            }
            Some(_) => {
                return Err(
                    "This installed package is not an eligible Marketplace release.".into(),
                );
            }
            None => InstallMode::KeepExisting(None),
        }
    };

    let mut download_file = |path: &str, limit| {
        let url = format!("{REPOSITORY}/{}/{path}?ref={}", listing.id, listing.commit);
        download(&url, limit)
    };
    let manifest = download_file("hoh-package.json", linux::MANIFEST_MAX)?;
    let hash = hoh_protocol::approval::hex(&Sha256::digest(&manifest));
    if listing.digest.strip_prefix("sha256:") != Some(hash.as_str()) {
        return Err("The downloaded manifest does not match the Marketplace release.".into());
    }
    let manifest_value: serde_json::Value = serde_json::from_slice(&manifest)
        .map_err(|_| "The downloaded Marketplace manifest is invalid.")?;
    if manifest_value
        .get("version")
        .and_then(serde_json::Value::as_str)
        != Some(listing.version.as_str())
    {
        return Err("The verified Marketplace manifest has a different version.".into());
    }
    let permissions = manifest_value
        .pointer("/requestedPermissions/ui")
        .and_then(serde_json::Value::as_array)
        .ok_or("The Marketplace manifest does not declare valid UI permissions.")?;
    let mut actual_permissions = permissions
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut listed_permissions = listing.permissions.clone();
    actual_permissions.sort();
    listed_permissions.sort();
    if actual_permissions != listed_permissions {
        return Err(
            "The Marketplace permission summary does not match the verified manifest.".into(),
        );
    }

    // The installer validates the relative entry path before it can be used in a request.
    linux::install_snapshot(profile, &listing.id, manifest, mode, |path| {
        let entry = path.to_str().ok_or("The plugin UI path is invalid.")?;
        download_file(entry, linux::ENTRY_MAX)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const CATALOG: &str =
        include_str!("../../../../ui/src/t3-entry/hoh-screens/marketplace/official.json");

    #[test]
    fn reads_only_the_optional_cover_from_the_marketplace_branch() {
        let cover =
            include_bytes!("../../../../ui/src/t3-entry/hoh-screens/marketplace/cabinet.webp");
        let media = read_cover("release-board", |url, limit| {
            assert_eq!(
                url,
                format!("{REPOSITORY}/release-board/marketplace-cover.webp?ref=marketplace")
            );
            assert_eq!(limit, COVER_MAX);
            Ok(cover.to_vec())
        });
        assert_eq!(media.unwrap().as_slice(), cover);
        let invalid_id = read_cover("../release-board", |_, _| {
            panic!("invalid IDs must not reach GitHub")
        });
        assert!(invalid_id.is_err());
        assert!(read_cover("release-board", |_, _| Ok(b"<svg/>".to_vec())).is_err());
        assert!(read_cover("release-board", |_, _| Err("Not found".into())).is_err());
    }

    fn release(id: &str) -> MarketplaceRelease {
        let listing = serde_json::from_str::<Vec<MarketplaceListing>>(CATALOG)
            .unwrap()
            .into_iter()
            .find(|listing| listing.id == id)
            .unwrap();
        MarketplaceRelease {
            id: listing.id,
            version: listing.version,
            commit: listing.commit,
            digest: listing.digest,
            permissions: listing.permissions,
        }
    }

    #[test]
    fn installs_and_updates_a_release_found_only_in_the_published_catalog() {
        let profile = tempfile::tempdir().unwrap();
        let id = "release-board";
        let script = b"export function mount(root) { root.textContent = 'Release board'; }";
        let entry_digest = format!(
            "sha256:{}",
            hoh_protocol::approval::hex(&Sha256::digest(script))
        );
        let mut previous = Vec::new();
        for (version, commit) in [("1.0.0", "a".repeat(40)), ("1.1.0", "b".repeat(40))] {
            let permissions = vec!["page".to_owned()];
            let manifest = serde_json::to_vec(&serde_json::json!({
                "formatVersion": 2, "id": id, "version": version,
                "ui": { "entry": "dist/ui.js" }, "digest": entry_digest,
                "requestedPermissions": { "ui": permissions },
                "contributes": { "ui": { "pages": [{ "id":"main", "handler":"mount", "name":"Release board" }] } },
                "requires": { "services": { "ui": { "protocolVersions": [1] } } }
            }))
            .unwrap();
            let release = MarketplaceRelease {
                id: id.into(),
                version: version.into(),
                commit,
                digest: format!(
                    "sha256:{}",
                    hoh_protocol::approval::hex(&Sha256::digest(&manifest))
                ),
                permissions,
            };
            let feed = serde_json::to_vec(&serde_json::json!([{
                "id": id, "name": "Release board", "description": "Releases",
                "version": version, "digest": release.digest, "commit": release.commit,
                "permissions": release.permissions, "previousDigests": previous,
            }]))
            .unwrap();
            let package = install_with(
                profile.path(),
                &release,
                previous.first().map(String::as_str),
                false,
                &[],
                |url, limit| {
                    if url == CATALOG_URL {
                        assert_eq!(limit, CATALOG_MAX);
                        return Ok(feed.clone());
                    }
                    if url == format!("{REPOSITORY}/{id}/dist/ui.js?ref={}", release.commit) {
                        return Ok(script.to_vec());
                    }
                    assert_eq!(
                        url,
                        format!("{REPOSITORY}/{id}/hoh-package.json?ref={}", release.commit)
                    );
                    Ok(manifest.clone())
                },
            )
            .unwrap();
            assert_eq!(package.version, version);
            assert_eq!(package.digest, entry_digest);
            assert_eq!(package.marketplace_digest(), release.digest);
            previous.push(package.marketplace_digest().to_owned());
        }
    }

    #[test]
    fn a_changed_or_unavailable_publication_stops_before_downloading_any_package() {
        let profile = tempfile::tempdir().unwrap();
        let selected = release("cabinet");
        let mut reverted: Vec<MarketplaceListing> = serde_json::from_str(CATALOG).unwrap();
        reverted[0].version = "0.0.4".into();
        reverted[0].digest = reverted[0].previous_digests.pop().unwrap();
        let mut invalid: Vec<MarketplaceListing> = serde_json::from_str(CATALOG).unwrap();
        invalid[0].commit = "main".into();
        for response in [
            Err("offline".to_owned()),
            Ok(b"[]".to_vec()),
            Ok(serde_json::to_vec(&reverted).unwrap()),
            Ok(serde_json::to_vec(&invalid).unwrap()),
        ] {
            let mut fetches = 0;
            assert!(
                install_with(profile.path(), &selected, None, false, &[], |url, _| {
                    assert_eq!(url, CATALOG_URL);
                    fetches += 1;
                    response.clone()
                })
                .is_err()
            );
            assert_eq!(fetches, 1);
        }
        assert!(!profile.path().join("external_plugins").exists());
    }

    #[test]
    fn downloads_only_the_selected_packages_runtime_files() {
        for (id, manifest, entry) in [
            (
                "cabinet",
                r#"{
  "formatVersion": 2,
  "id": "cabinet",
  "version": "0.0.5",
  "digest": "sha256:6762b4ec86b28cf120db5b69cb2bc4d15312e0419cd88b7c260070897ba00ecb",
  "ui": {
    "entry": "dist/ui.js"
  },
  "requestedPermissions": {
    "ui": [
      "page",
      "secretaryChat",
      "storage",
      "reportPreview"
    ]
  },
  "contributes": {
    "ui": {
      "pages": [
        {
          "id": "main",
          "name": "Кабинет",
          "handler": "mount",
          "sidebarLabel": "Кабинет"
        }
      ]
    }
  },
  "requires": {
    "services": {
      "ui": {
        "protocolVersions": [
          6
        ]
      }
    }
  }
}
"#
                .as_bytes(),
                Some("dist/ui.js"),
            ),
            (
                "carousel",
                r#"{
  "formatVersion": 2,
  "id": "carousel",
  "version": "0.3.0",
  "requestedPermissions": {
    "ui": ["homeReviewCarousel", "reviewQueue", "openQuickView"]
  },
  "contributes": {
    "ui": {
      "homeReviewCarousel": { "title": "Tasks for review" }
    }
  },
  "requires": {
    "services": { "ui": { "protocolVersions": [6] } }
  }
}
"#
                .as_bytes(),
                None,
            ),
        ] {
            let profile = tempfile::tempdir().unwrap();
            let release = release(id);
            let mut urls = Vec::new();
            let result = install_with(profile.path(), &release, None, false, &[], |url, _limit| {
                if url == CATALOG_URL {
                    return Ok(CATALOG.as_bytes().to_vec());
                }
                urls.push(url.to_owned());
                if urls.len() == 1 {
                    return Ok(manifest.to_vec());
                }
                Ok(b"changed script".to_vec())
            });
            let listing = serde_json::from_str::<Vec<MarketplaceListing>>(CATALOG)
                .unwrap()
                .into_iter()
                .find(|listing| listing.id == id)
                .unwrap();
            let expected: Vec<_> = std::iter::once("hoh-package.json")
                .chain(entry)
                .map(|path| format!("{REPOSITORY}/{id}/{path}?ref={}", listing.commit))
                .collect();
            assert_eq!(urls, expected);
            if entry.is_some() {
                assert!(result.is_err());
                assert!(!profile.path().join("external_plugins").join(id).exists());
            } else {
                let package = result.unwrap();
                assert_eq!(package.id, id);
                assert_eq!(package.digest, listing.digest);
            }
        }
    }

    #[test]
    fn stops_before_installing_unknown_or_modified_packages() {
        let profile = tempfile::tempdir().unwrap();
        let mut calls = 0;
        let mut download = |url: &str, _: u64| {
            if url == CATALOG_URL {
                return Ok(CATALOG.as_bytes().to_vec());
            }
            calls += 1;
            Ok(Vec::new())
        };
        assert!(
            install_with(
                profile.path(),
                &MarketplaceRelease {
                    id: "../cabinet".into(),
                    version: "0.0.4".into(),
                    commit: "3baa38f22330adb1d712e5a001589ad421432b70".into(),
                    digest: "sha256:invalid".into(),
                    permissions: vec![],
                },
                None,
                false,
                &[],
                &mut download
            )
            .is_err()
        );
        assert!(
            install_with(
                profile.path(),
                &release("cabinet"),
                Some("local-build"),
                false,
                &[],
                &mut download
            )
            .is_err()
        );
        assert!(
            install_with(
                profile.path(),
                &release("cabinet"),
                None,
                false,
                &[],
                &mut download
            )
            .is_err()
        );
        let mut stale = release("cabinet");
        stale.version = "0.0.3".into();
        assert!(install_with(profile.path(), &stale, None, false, &[], &mut download).is_err());
        assert_eq!(calls, 1);
        assert!(!profile.path().join("external_plugins").exists());
    }
}
