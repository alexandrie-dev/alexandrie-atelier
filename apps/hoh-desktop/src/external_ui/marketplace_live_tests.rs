//! Opt-in local checks across GitHub organization discovery and the real installer.
use super::*;

fn release(item: &MarketplaceListing) -> MarketplaceRelease {
    MarketplaceRelease {
        id: item.id.clone(),
        repository: item.repository.clone(),
        version: item.version.clone(),
        commit: item.commit.clone(),
        digest: item.digest.clone(),
        permissions: item.permissions.clone(),
    }
}

#[test]
#[ignore = "requires live GitHub and a task-owned published fixture; run explicitly on this computer"]
fn discovers_and_installs_a_new_repository_then_upgrades_a_legacy_snapshot() {
    let fixture_id =
        std::env::var("HOH_E2E_PLUGIN_ID").expect("set the newly published fixture ID");
    let fixture_repository = std::env::var("HOH_E2E_PLUGIN_REPOSITORY")
        .expect("set the newly published fixture repository");
    let discovered = list().expect("live organization discovery failed");
    let fixture = discovered
        .listings
        .iter()
        .find(|item| item.id == fixture_id)
        .expect("new repository was not discovered through the organization");
    assert_eq!(fixture.repository, fixture_repository);
    let fresh = tempfile::tempdir().unwrap();
    let installed = install(fresh.path(), &release(fixture), None, false, &[])
        .expect("new fixture install failed");
    assert_eq!(installed.marketplace_digest(), fixture.digest);
    let folder = fresh.path().join("external_plugins").join(&fixture.id);
    let manifest = std::fs::read(folder.join("hoh-package.json")).unwrap();
    assert_eq!(
        format!(
            "sha256:{}",
            hoh_protocol::approval::hex(&Sha256::digest(&manifest))
        ),
        fixture.digest
    );
    let value: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    let entry = value
        .pointer("/ui/entry")
        .and_then(serde_json::Value::as_str)
        .unwrap();
    let script = std::fs::read(folder.join(entry)).unwrap();
    assert_eq!(
        format!(
            "sha256:{}",
            hoh_protocol::approval::hex(&Sha256::digest(script))
        ),
        value["digest"].as_str().unwrap()
    );
    println!(
        "LIVE: discovered and installed {} from {}",
        fixture.id, fixture.repository
    );

    let cabinet = discovered
        .listings
        .iter()
        .find(|item| item.id == "cabinet")
        .expect("Cabinet publication missing");
    let image = cover(&release(cabinet)).expect("pinned Cabinet cover download failed");
    assert!(image.starts_with(b"RIFF") && image.get(8..12) == Some(b"WEBP"));
    let legacy_profile = tempfile::tempdir().unwrap();
    let mut token = crate::github_download::github_token(|| false);
    // Historical runtime files are compatibility evidence, never a discovery source.
    let old_base = "https://api.github.com/repos/alexandrie-dev/ah-plugins/contents/cabinet";
    let old_commit = "28d816aef3e90f48b35a029e88f2500455c49ac9";
    let old_manifest = crate::github_download::download_github_plugin_file(
        &format!("{old_base}/hoh-package.json?ref={old_commit}"),
        linux::MANIFEST_MAX,
        &mut token,
    )
    .expect("legacy manifest download failed");
    let previous = linux::install_snapshot(
        legacy_profile.path(),
        "cabinet",
        old_manifest,
        InstallMode::KeepExisting(None),
        |path| {
            crate::github_download::download_github_plugin_file(
                &format!("{old_base}/{}?ref={old_commit}", path.to_str().unwrap()),
                linux::ENTRY_MAX,
                &mut token,
            )
        },
    )
    .expect("legacy snapshot installation failed");
    assert!(
        cabinet
            .previous_digests
            .iter()
            .any(|digest| digest == previous.marketplace_digest())
    );
    let saved = legacy_profile
        .path()
        .join("external_plugin_data/cabinet/saved-project");
    std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
    std::fs::write(&saved, b"existing project data").unwrap();
    let updated = install(
        legacy_profile.path(),
        &release(cabinet),
        Some(previous.marketplace_digest()),
        false,
        &[],
    )
    .expect("legacy to independent repository update failed");
    assert_eq!(updated.marketplace_digest(), cabinet.digest);
    assert_eq!(updated.version, cabinet.version);
    assert_eq!(std::fs::read(saved).unwrap(), b"existing project data");
    println!(
        "LIVE: upgraded Cabinet {} to {} through organization discovery; saved data preserved",
        previous.version, updated.version
    );
}
