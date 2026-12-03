use super::{MarketplaceRelease, PagePlugin, linux};
use linux::InstallMode;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::Path;

const REPOSITORY: &str = "https://api.github.com/repos/alexandrie-dev/ah-plugins/contents";
const CATALOG: &str =
    include_str!("../../../../ui/src/t3-entry/hoh-screens/marketplace/official.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    id: String,
    version: String,
    commit: String,
    digest: String,
    permissions: Vec<String>,
    #[serde(default)]
    previous_digests: Vec<String>,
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
    let listings: Vec<Listing> = serde_json::from_str(CATALOG)
        .map_err(|_| "The official marketplace catalog is invalid.")?;
    let listing = listings
        .into_iter()
        .find(|listing| listing.id == release.id)
        .ok_or("This plugin is not in the official marketplace.")?;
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

    fn release(id: &str) -> MarketplaceRelease {
        let listing = serde_json::from_str::<Vec<Listing>>(CATALOG)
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
                urls.push(url.to_owned());
                if urls.len() == 1 {
                    return Ok(manifest.to_vec());
                }
                Ok(b"changed script".to_vec())
            });
            let listing: Listing = serde_json::from_str::<Vec<Listing>>(CATALOG)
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
        let mut download = |_: &str, _: u64| {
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
