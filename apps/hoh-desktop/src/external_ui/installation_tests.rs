use super::{PagePlugin, linux};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Barrier,
    thread,
};

const ENTRY: &str = "dist/workspace.js";
const MANIFEST: &str = "hoh-package.json";
const FIRST: &[u8] = b"export function mount(root) { root.textContent = 'First'; }";
const SECOND: &[u8] = b"export function mount(root) { root.textContent = 'Second'; }";

fn manifest(id: &str, version: &str, script: &[u8]) -> Value {
    let digest = hoh_protocol::approval::hex(&Sha256::digest(script));
    json!({
        "formatVersion": 2,
        "id": id,
        "version": version,
        "digest": format!("sha256:{digest}"),
        "ui": {"entry": ENTRY},
        "requestedPermissions": {"ui": ["page"]},
        "contributes": {"ui": {"pages": [{
            "id": "main", "handler": "mount", "name": id, "sidebarLabel": id
        }]}},
        "requires": {"services": {"ui": {"protocolVersions": [1]}}}
    })
}

fn write_manifest(package: &Path, manifest: &Value) {
    fs::write(
        package.join(MANIFEST),
        serde_json::to_vec(manifest).unwrap(),
    )
    .unwrap();
}

fn source(root: &Path, id: &str, version: &str, script: &[u8]) -> PathBuf {
    let package = root.join(id);
    fs::create_dir_all(package.join("dist")).unwrap();
    fs::write(package.join(ENTRY), script).unwrap();
    write_manifest(&package, &manifest(id, version, script));
    package
}

fn names(directory: &Path) -> Vec<String> {
    let mut entries: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    entries.sort();
    entries
}

fn concurrent_install(
    profile: &Path,
    left: &Path,
    right: &Path,
) -> [Result<PagePlugin, String>; 2] {
    let ready = Barrier::new(2);
    thread::scope(|scope| {
        let run = |package| {
            ready.wait();
            linux::install(profile, package, None)
        };
        let first = scope.spawn(move || run(left));
        let second = run(right);
        [first.join().unwrap(), second]
    })
}

#[test]
fn installs_only_runtime_files_from_an_author_folder_without_a_checkout() {
    let profile = tempfile::tempdir().unwrap();
    let author = tempfile::tempdir().unwrap();
    let prepared = source(author.path(), "independent", "1.2.3-beta.1", FIRST);
    fs::write(prepared.join("README.md"), b"Author-only notes").unwrap();
    fs::write(prepared.join("dist/workspace.js.map"), b"{}").unwrap();

    let installed = linux::install(profile.path(), &prepared, None).unwrap();
    drop(author);
    assert_eq!(installed.version, "1.2.3-beta.1");
    let catalog = linux::catalog(profile.path()).unwrap();
    assert_eq!(catalog.packages, [installed.clone()]);
    assert!(
        linux::open(profile.path(), &installed)
            .unwrap()
            .is_workspace_page()
    );
    let root = profile.path().join("external_plugins");
    let package = root.join("independent");
    assert_eq!(names(&root), ["independent"]);
    assert_eq!(names(&package), ["dist", MANIFEST]);
    assert_eq!(names(&package.join("dist")), ["workspace.js"]);
    assert_eq!(fs::read(package.join(ENTRY)).unwrap(), FIRST);
    for path in [root, package] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

#[test]
fn races_two_distinct_versions_of_one_id_without_mixing_their_files() {
    let profile = tempfile::tempdir().unwrap();
    let authors = tempfile::tempdir().unwrap();
    let first = source(&authors.path().join("a"), "same-id", "1.0.0", FIRST);
    let second = source(&authors.path().join("b"), "same-id", "2.0.0", SECOND);

    let [a, b] = concurrent_install(profile.path(), &first, &second);
    let (installed, rejected, winner, script) = match (a, b) {
        (Ok(a), Err(b)) => (a, b, first, FIRST),
        (Err(a), Ok(b)) => (b, a, second, SECOND),
        outcome => panic!("expected exactly one published package, got {outcome:?}"),
    };
    assert!(rejected.contains("A different package is already installed"));
    let root = profile.path().join("external_plugins");
    let package = root.join("same-id");
    assert_eq!(names(&root), ["same-id"]);
    assert_eq!(fs::read(package.join(ENTRY)).unwrap(), script);
    assert_eq!(
        fs::read(package.join(MANIFEST)).unwrap(),
        fs::read(winner.join(MANIFEST)).unwrap()
    );
    assert_eq!(
        linux::catalog(profile.path()).unwrap().packages,
        [installed.clone()]
    );
    assert!(linux::open(profile.path(), &installed).is_ok());
}

#[test]
fn races_identical_installs_and_returns_the_same_published_package() {
    let profile = tempfile::tempdir().unwrap();
    let author = tempfile::tempdir().unwrap();
    let prepared = source(author.path(), "identical", "1.0.0", FIRST);
    let [first, second] = concurrent_install(profile.path(), &prepared, &prepared);
    let package = first.unwrap();
    assert_eq!(second.unwrap(), package);
    assert_eq!(
        names(&profile.path().join("external_plugins")),
        ["identical"]
    );
    assert_eq!(linux::catalog(profile.path()).unwrap().packages, [package]);
}

#[test]
fn installs_distinct_packages_concurrently_and_reopens_a_sorted_catalog() {
    let profile = tempfile::tempdir().unwrap();
    let author = tempfile::tempdir().unwrap();
    let first = source(author.path(), "zeta", "1.0.0", FIRST);
    let second = source(author.path(), "alpha", "1.0.0", SECOND);
    let [zeta, alpha] = concurrent_install(profile.path(), &first, &second);
    let (zeta, alpha) = (zeta.unwrap(), alpha.unwrap());
    drop(author);
    assert_eq!(
        linux::catalog(profile.path()).unwrap().packages,
        [alpha.clone(), zeta.clone()]
    );
    assert!(linux::open(profile.path(), &zeta).is_ok());
    assert!(linux::open(profile.path(), &alpha).is_ok());
    assert_eq!(
        names(&profile.path().join("external_plugins")),
        ["alpha", "zeta"]
    );
}

#[test]
fn keeps_same_id_packages_and_reviewed_versions_in_their_own_profiles() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let authors = tempfile::tempdir().unwrap();
    let original = source(&authors.path().join("left"), "shared", "1.0.0", FIRST);
    let updated = source(&authors.path().join("right"), "shared", "1.0.1", SECOND);
    let a = linux::install(left.path(), &original, None).unwrap();
    let b = linux::install(right.path(), &updated, None).unwrap();
    assert_eq!(linux::catalog(left.path()).unwrap().packages, [a.clone()]);
    assert_eq!(linux::catalog(right.path()).unwrap().packages, [b.clone()]);
    assert!(linux::open(left.path(), &a).is_ok());
    assert!(linux::open(right.path(), &b).is_ok());
    for (profile, foreign) in [(left.path(), &b), (right.path(), &a)] {
        assert!(
            linux::open(profile, foreign)
                .err()
                .unwrap()
                .contains("changed")
        );
    }
}

#[test]
fn keeps_a_reviewed_prepared_package_uninstalled_when_only_its_entry_changes() {
    let profile = tempfile::tempdir().unwrap();
    let author = tempfile::tempdir().unwrap();
    let prepared = source(author.path(), "reviewed", "1.0.0", FIRST);
    let reviewed = linux::install(profile.path(), &prepared, None).unwrap();
    let destination = tempfile::tempdir().unwrap();
    fs::write(prepared.join(ENTRY), SECOND).unwrap();
    write_manifest(&prepared, &manifest("reviewed", "1.0.0", SECOND));

    let rejection = linux::install(destination.path(), &prepared, Some(&reviewed)).unwrap_err();
    assert!(rejection.contains("The prepared plugin changed"));
    assert!(
        linux::catalog(destination.path())
            .unwrap()
            .packages
            .is_empty()
    );
    assert!(names(&destination.path().join("external_plugins")).is_empty());
    assert!(linux::open(profile.path(), &reviewed).is_ok());

    let installed = linux::install(destination.path(), &prepared, None).unwrap();
    assert_ne!(installed.digest, reviewed.digest);
    assert!(linux::open(destination.path(), &installed).is_ok());
}

#[test]
fn rejects_extraneous_state_and_ambiguous_permissions_without_hiding_other_plugins() {
    let profile = tempfile::tempdir().unwrap();
    let author = tempfile::tempdir().unwrap();
    let valid_source = source(author.path(), "good", "1.0.0", FIRST);
    let mut valid = manifest("good", "1.0.0", FIRST);
    valid["contributes"]["ui"]["pages"][0]["stateSchema"] =
        json!({"additionalProperties": false, "type": "object"});
    write_manifest(&valid_source, &valid);
    let good = linux::install(profile.path(), &valid_source, None).unwrap();

    let bad_source = source(author.path(), "rejected", "1.0.0", SECOND);
    let valid = manifest("rejected", "1.0.0", SECOND);
    for (pointer, value, reason) in [
        (
            "/contributes/ui/pages/0/stateSchema",
            json!({"type": "object", "additionalProperties": true}),
            "UI-only page contract",
        ),
        (
            "/requestedPermissions/ui",
            json!(["page", "page"]),
            "supported external UI contract",
        ),
        (
            "/contributes/ui/homeReviewCarousel",
            json!({"title": "Tasks"}),
            "supported external UI contract",
        ),
    ] {
        let mut candidate = valid.clone();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        candidate.pointer_mut(parent).unwrap()[key] = value;
        write_manifest(&bad_source, &candidate);
        assert!(
            linux::install(profile.path(), &bad_source, None)
                .unwrap_err()
                .contains(reason)
        );
        assert_eq!(
            linux::catalog(profile.path()).unwrap().packages,
            [good.clone()]
        );
        assert_eq!(names(&profile.path().join("external_plugins")), ["good"]);
    }

    write_manifest(&bad_source, &valid);
    let recovered = linux::install(profile.path(), &bad_source, None).unwrap();
    assert!(linux::open(profile.path(), &good).is_ok());
    assert!(linux::open(profile.path(), &recovered).is_ok());
}

#[test]
fn retries_a_failed_entry_download_against_the_same_manifest() {
    let profile = tempfile::tempdir().unwrap();
    let manifest = serde_json::to_vec(&manifest("retryable", "1.0.0", FIRST)).unwrap();
    let failure = linux::install_snapshot(
        profile.path(),
        "retryable",
        manifest.clone(),
        linux::InstallMode::KeepExisting(None),
        |entry| {
            assert_eq!(entry, Path::new(ENTRY));
            Err("download interrupted".into())
        },
    );
    assert_eq!(failure.unwrap_err(), "download interrupted");
    assert!(!profile.path().join("external_plugins").exists());
    let installed = linux::install_snapshot(
        profile.path(),
        "retryable",
        manifest,
        linux::InstallMode::KeepExisting(None),
        |entry| {
            assert_eq!(entry, Path::new(ENTRY));
            Ok(FIRST.to_vec())
        },
    )
    .unwrap();
    assert!(linux::open(profile.path(), &installed).is_ok());
    assert_eq!(
        names(&profile.path().join("external_plugins")),
        ["retryable"]
    );
}
