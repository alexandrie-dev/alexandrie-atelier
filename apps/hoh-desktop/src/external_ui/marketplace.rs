use super::{PagePlugin, linux};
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
    commit: String,
    digest: String,
    #[serde(default)]
    previous_digests: Vec<String>,
}

pub(super) fn install(
    profile: &Path,
    id: &str,
    installed_digest: Option<&str>,
) -> Result<PagePlugin, String> {
    let mut token = None;
    install_with(profile, id, installed_digest, |url, limit| {
        crate::auto_update::download_github_plugin_file(url, limit, &mut token)
    })
}

fn install_with(
    profile: &Path,
    id: &str,
    installed_digest: Option<&str>,
    mut download: impl FnMut(&str, u64) -> Result<Vec<u8>, String>,
) -> Result<PagePlugin, String> {
    let listings: Vec<Listing> = serde_json::from_str(CATALOG)
        .map_err(|_| "The official marketplace catalog is invalid.")?;
    let listing = listings
        .into_iter()
        .find(|listing| listing.id == id)
        .ok_or("This plugin is not in the official marketplace.")?;
    let mode = match installed_digest {
        Some(installed_digest)
            if listing
                .previous_digests
                .iter()
                .any(|digest| digest == installed_digest) =>
        {
            InstallMode::UpdateMarketplace { installed_digest }
        }
        Some(_) => {
            return Err("This installed package is not an eligible Marketplace release.".into());
        }
        None => InstallMode::KeepExisting(None),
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

    // The installer validates the relative entry path before it can be used in a request.
    linux::install_snapshot(profile, &listing.id, manifest, mode, |path| {
        let entry = path.to_str().ok_or("The plugin UI path is invalid.")?;
        download_file(entry, linux::ENTRY_MAX)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_only_the_selected_packages_runtime_files() {
        for (id, manifest, entry) in [
            (
                "cabinet",
                r#"{
  "formatVersion": 2,
  "id": "cabinet",
  "version": "0.0.4",
  "digest": "sha256:993a00e7fdebc8ede7620fb894442158b1e01ed4d0cb0eb74685beb9324785f0",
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
            let mut urls = Vec::new();
            let result = install_with(profile.path(), id, None, |url, _limit| {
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
        assert!(install_with(profile.path(), "../cabinet", None, &mut download).is_err());
        assert!(
            install_with(
                profile.path(),
                "cabinet",
                Some("local-build"),
                &mut download
            )
            .is_err()
        );
        assert!(install_with(profile.path(), "cabinet", None, &mut download).is_err());
        assert_eq!(calls, 1);
        assert!(!profile.path().join("external_plugins").exists());
    }
}
