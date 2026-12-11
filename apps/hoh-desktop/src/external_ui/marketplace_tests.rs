use super::*;
const CATALOG: &str = include_str!("marketplace.test.json");

fn repository(name: &str) -> serde_json::Value {
    serde_json::json!({"name": name, "full_name": format!("alexandrie-dev/{name}"),
        "owner": {"login":"alexandrie-dev"}, "archived":false, "disabled":false, "topics":["atelier-plugin"]})
}

fn feed(url: &str, publications: &[u8]) -> Option<Vec<u8>> {
    let records: Vec<serde_json::Value> = serde_json::from_slice(publications).unwrap();
    if url == organization_url(1) {
        return Some(
            serde_json::to_vec(
                &records
                    .iter()
                    .map(|record| {
                        repository(
                            record["repository"]
                                .as_str()
                                .unwrap()
                                .strip_prefix("alexandrie-dev/")
                                .unwrap(),
                        )
                    })
                    .collect::<Vec<_>>(),
            )
            .unwrap(),
        );
    }
    records
        .iter()
        .find(|record| publication_url(record["repository"].as_str().unwrap()) == url)
        .map(|record| serde_json::to_vec(record).unwrap())
}

fn selected(item: &MarketplaceListing) -> MarketplaceRelease {
    MarketplaceRelease {
        id: item.id.clone(),
        repository: item.repository.clone(),
        version: item.version.clone(),
        commit: item.commit.clone(),
        digest: item.digest.clone(),
        permissions: item.permissions.clone(),
    }
}

fn release(id: &str) -> MarketplaceRelease {
    selected(
        &serde_json::from_str::<Vec<MarketplaceListing>>(CATALOG)
            .unwrap()
            .into_iter()
            .find(|item| item.id == id)
            .unwrap(),
    )
}

#[test]
fn paginates_and_filters_the_organization_before_reading_publications() {
    let mut publication = serde_json::from_str::<serde_json::Value>(CATALOG).unwrap()[0].clone();
    publication["id"] = "new-page".into();
    publication["repository"] = "alexandrie-dev/IndependentPlugin".into();
    let first = (0..PAGE_SIZE)
        .map(|i| {
            let mut repo = repository(&format!("application-{i}"));
            repo["topics"] = serde_json::json!([]);
            repo
        })
        .collect::<Vec<_>>();
    let mut archived = repository("archived");
    archived["archived"] = true.into();
    let mut disabled = repository("disabled");
    disabled["disabled"] = true.into();
    let mut foreign = repository("foreign");
    foreign["owner"]["login"] = "someone-else".into();
    let mut calls = 0;
    let result = read_listings(&mut |url, limit| {
        calls += 1;
        if url == organization_url(1) {
            assert_eq!(limit, ORG_PAGE_MAX);
            return Ok(serde_json::to_vec(&first).unwrap());
        }
        if url == organization_url(2) {
            return Ok(serde_json::to_vec(&vec![
                archived.clone(),
                disabled.clone(),
                foreign.clone(),
                repository("IndependentPlugin"),
            ])
            .unwrap());
        }
        assert_eq!(url, publication_url("alexandrie-dev/IndependentPlugin"));
        assert_eq!(limit, PUBLICATION_MAX);
        Ok(serde_json::to_vec(&publication).unwrap())
    })
    .unwrap();
    assert_eq!(calls, 3);
    assert_eq!(result.listings.len(), 1);
    assert_eq!(result.listings[0].id, "new-page");
    assert!(result.warnings.is_empty());
}

#[test]
fn refuses_incomplete_or_unbounded_org_enumeration() {
    let full = serde_json::to_vec(
        &(0..PAGE_SIZE)
            .map(|i| repository(&format!("project-{i}")))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let mut calls = 0;
    assert!(
        read_listings(&mut |url, _| {
            calls += 1;
            assert_eq!(url, organization_url(calls));
            Ok(full.clone())
        })
        .is_err()
    );
    assert_eq!(calls, MAX_PAGES);
    assert!(
        read_listings(&mut |url, _| {
            if url == organization_url(1) {
                Ok(full.clone())
            } else {
                Err("offline".into())
            }
        })
        .is_err()
    );
}

#[test]
fn isolates_bad_publications_and_quarantines_all_colliding_ids() {
    let original: Vec<serde_json::Value> = serde_json::from_str(CATALOG).unwrap();
    let mut collision = original[0].clone();
    collision["repository"] = "alexandrie-dev/conflicting-plugin".into();
    let mut bad = original[0].clone();
    bad["repository"] = "other-org/forged-source".into();
    let roster = vec![
        repository("atelier-plugin-cabinet"),
        repository("atelier-plugin-carousel"),
        repository("conflicting-plugin"),
        repository("invalid-plugin"),
    ];
    let result = read_listings(&mut |url, _| {
        if url == organization_url(1) {
            return Ok(serde_json::to_vec(&roster).unwrap());
        }
        if url == publication_url("alexandrie-dev/conflicting-plugin") {
            return Ok(serde_json::to_vec(&collision).unwrap());
        }
        if url == publication_url("alexandrie-dev/invalid-plugin") {
            return Ok(serde_json::to_vec(&bad).unwrap());
        }
        Ok(feed(url, CATALOG.as_bytes()).expect("only eligible publications may be fetched"))
    })
    .unwrap();
    assert_eq!(result.listings.len(), 1);
    assert_eq!(result.listings[0].id, "carousel");
    assert_eq!(result.warnings.len(), 2);
    assert!(
        result
            .warnings
            .iter()
            .any(|message| message.contains("conflicting ID"))
    );
}

#[test]
fn invalid_release_metadata_never_retargets_its_source() {
    let original = serde_json::from_str::<serde_json::Value>(CATALOG).unwrap()[0].clone();
    for (field, value) in [
        ("repository", serde_json::json!("other-org/plugin")),
        (
            "repository",
            serde_json::json!("alexandrie-dev/another-repository"),
        ),
        (
            "repository",
            serde_json::json!("alexandrie-dev/plugin?ref=main"),
        ),
        ("commit", serde_json::json!("main")),
        ("version", serde_json::json!("not-a-version")),
        ("digest", serde_json::json!("sha256:invalid")),
        ("previousDigests", serde_json::json!([original["digest"]])),
    ] {
        let mut bad = original.clone();
        bad[field] = value;
        let mut calls = 0;
        let result = read_listings(&mut |url, _| {
            calls += 1;
            if url == organization_url(1) {
                return Ok(
                    serde_json::to_vec(&vec![repository("atelier-plugin-cabinet")]).unwrap(),
                );
            }
            assert_eq!(
                url,
                publication_url("alexandrie-dev/atelier-plugin-cabinet")
            );
            Ok(serde_json::to_vec(&bad).unwrap())
        })
        .unwrap();
        assert_eq!(calls, 2);
        assert!(result.listings.is_empty());
        assert_eq!(result.warnings.len(), 1);
    }
}

#[test]
fn reads_a_cover_with_only_targeted_source_checks() {
    let image = include_bytes!("../../../../ui/src/t3-entry/hoh-screens/marketplace/cabinet.webp");
    let selected = release("cabinet");
    let mut calls = 0;
    let bytes = read_cover(&selected, |url, limit| {
        calls += 1;
        if url == "https://api.github.com/repos/alexandrie-dev/atelier-plugin-cabinet" {
            return Ok(serde_json::to_vec(&repository("atelier-plugin-cabinet")).unwrap());
        }
        assert_eq!(
            url,
            format!(
                "https://api.github.com/repos/{}/contents/marketplace-cover.webp?ref={}",
                selected.repository, selected.commit
            )
        );
        assert_eq!(limit, COVER_MAX);
        Ok(image.to_vec())
    })
    .unwrap();
    assert_eq!(
        calls, 2,
        "covers must not enumerate unrelated plugin repositories"
    );
    assert_eq!(bytes.as_slice(), image);
    for field in ["archived", "disabled", "topics", "owner"] {
        let mut bad = repository("atelier-plugin-cabinet");
        match field {
            "topics" => bad["topics"] = serde_json::json!([]),
            "owner" => bad["owner"]["login"] = "foreign-owner".into(),
            _ => bad[field] = true.into(),
        }
        assert!(
            read_cover(&selected, |url, _| {
                assert_eq!(url, repository_url(&selected.repository));
                Ok(serde_json::to_vec(&bad).unwrap())
            })
            .is_err()
        );
    }
    let mut invalid = selected.clone();
    invalid.repository = "other-org/plugin".into();
    assert!(read_cover(&invalid, |_, _| panic!("foreign source reached GitHub")).is_err());
    invalid = selected.clone();
    invalid.commit = "main".into();
    assert!(read_cover(&invalid, |_, _| panic!("mutable ref reached GitHub")).is_err());
    assert!(
        read_cover(&selected, |url, _| {
            if url == repository_url(&selected.repository) {
                Ok(serde_json::to_vec(&repository("atelier-plugin-cabinet")).unwrap())
            } else {
                Ok(b"not webp".to_vec())
            }
        })
        .is_err()
    );
}

#[test]
fn installs_and_updates_an_independently_published_release_without_touching_data() {
    let profile = tempfile::tempdir().unwrap();
    let data = profile.path().join("external_plugin_data/new-tool/record");
    std::fs::create_dir_all(data.parent().unwrap()).unwrap();
    std::fs::write(&data, b"saved state").unwrap();
    let script = b"export function mount(root) { root.textContent = 'New tool'; }";
    let entry_digest = format!(
        "sha256:{}",
        hoh_protocol::approval::hex(&Sha256::digest(script))
    );
    let mut previous = Vec::new();
    for (version, commit) in [("1.0.0", "a".repeat(40)), ("1.1.0", "b".repeat(40))] {
        let manifest = serde_json::to_vec(&serde_json::json!({
            "formatVersion":2,"id":"new-tool","version":version,"ui":{"entry":"dist/ui.js"},"digest":entry_digest,
            "requestedPermissions":{"ui":["page"]},"contributes":{"ui":{"pages":[{"id":"main","handler":"mount","name":"New tool"}]}},
            "requires":{"services":{"ui":{"protocolVersions":[1]}}}
        })).unwrap();
        let release = MarketplaceRelease {
            id: "new-tool".into(),
            repository: "alexandrie-dev/independent-tools".into(),
            version: version.into(),
            commit,
            digest: format!(
                "sha256:{}",
                hoh_protocol::approval::hex(&Sha256::digest(&manifest))
            ),
            permissions: vec!["page".into()],
        };
        let publications = serde_json::to_vec(&serde_json::json!([{
            "id":release.id,"repository":release.repository,"name":"New tool","description":"Independent release",
            "version":version,"commit":release.commit,"digest":release.digest,"permissions":release.permissions,"previousDigests":previous
        }])).unwrap();
        let installed = install_with(
            profile.path(),
            &release,
            previous.first().map(String::as_str),
            false,
            &[],
            |url, _| {
                if let Some(bytes) = feed(url, &publications) {
                    return Ok(bytes);
                }
                if url
                    == format!(
                        "https://api.github.com/repos/{}/contents/hoh-package.json?ref={}",
                        release.repository, release.commit
                    )
                {
                    return Ok(manifest.clone());
                }
                assert_eq!(
                    url,
                    format!(
                        "https://api.github.com/repos/{}/contents/dist/ui.js?ref={}",
                        release.repository, release.commit
                    )
                );
                Ok(script.to_vec())
            },
        )
        .unwrap();
        assert_eq!(installed.version, version);
        assert_eq!(installed.marketplace_digest(), release.digest);
        assert_eq!(std::fs::read(&data).unwrap(), b"saved state");
        previous.push(installed.marketplace_digest().to_owned());
    }
}

#[test]
fn changed_or_withdrawn_publications_stop_before_runtime_downloads() {
    let selected = release("cabinet");
    let original: Vec<serde_json::Value> = serde_json::from_str(CATALOG).unwrap();
    let mut changed = original.clone();
    changed[0]["version"] = "0.0.4".into();
    let mut retargeted = original.clone();
    retargeted[0]["repository"] = "alexandrie-dev/replacement-source".into();
    for records in [Vec::new(), changed, retargeted] {
        let profile = tempfile::tempdir().unwrap();
        let publications = serde_json::to_vec(&records).unwrap();
        assert!(
            install_with(profile.path(), &selected, None, false, &[], |url, _| Ok(
                feed(url, &publications).expect("must stop before runtime downloads")
            ))
            .is_err()
        );
        assert!(!profile.path().join("external_plugins").exists());
    }
    let profile = tempfile::tempdir().unwrap();
    assert!(
        install_with(
            profile.path(),
            &selected,
            Some("local-build"),
            false,
            &[],
            |url, _| Ok(feed(url, CATALOG.as_bytes())
                .expect("ineligible local package must not download runtime files"))
        )
        .is_err()
    );
}
#[test]
fn discovers_unknown_plugin_directly_from_the_organization() {
    let mut publication: serde_json::Value =
        serde_json::from_str::<serde_json::Value>(CATALOG).unwrap()[0].clone();
    publication["id"] = "fresh-notes".into();
    publication["repository"] = "alexandrie-dev/fresh-notes-repository".into();
    let mut publication_read = false;
    let discovered = read_listings(&mut |url, _| {
            assert!(!url.contains("ah-plugins"), "discovery must not consult a central repository");
            if url.starts_with("https://api.github.com/orgs/alexandrie-dev/repos?") {
                return Ok(serde_json::to_vec(&serde_json::json!([{
                    "name": "fresh-notes-repository", "full_name": "alexandrie-dev/fresh-notes-repository",
                    "owner": { "login": "alexandrie-dev" }, "archived": false, "disabled": false,
                    "topics": ["atelier-plugin"]
                }])).unwrap());
            }
            assert_eq!(url, "https://api.github.com/repos/alexandrie-dev/fresh-notes-repository/contents/marketplace.json");
            publication_read = true;
            Ok(serde_json::to_vec(&publication).unwrap())
        }).unwrap();
    assert!(publication_read);
    let result = serde_json::to_value(discovered).unwrap();
    assert_eq!(result["listings"][0]["id"], "fresh-notes");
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
            if let Some(bytes) = feed(url, CATALOG.as_bytes()) {
                return Ok(bytes);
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
            .map(|path| file_url(&listing, path))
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
