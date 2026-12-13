use super::{MarketplaceDiscovery, MarketplaceListing, MarketplaceRelease, PagePlugin, linux};
use linux::InstallMode;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

const ORGANIZATION: &str = "alexandrie-dev";
const PLUGIN_TOPIC: &str = "atelier-plugin";
const PAGE_SIZE: usize = 100;
const MAX_PAGES: usize = 100;
const ORG_PAGE_MAX: u64 = 2 * 1024 * 1024;
const PUBLICATION_MAX: u64 = 256 * 1024;
const COVER_MAX: u64 = 1024 * 1024;

#[derive(serde::Deserialize)]
struct Repository {
    name: String,
    full_name: String,
    owner: RepositoryOwner,
    archived: bool,
    disabled: bool,
    #[serde(default)]
    topics: Vec<String>,
}

#[derive(serde::Deserialize)]
struct RepositoryOwner {
    login: String,
}

fn organization_url(page: usize) -> String {
    format!(
        "https://api.github.com/orgs/{ORGANIZATION}/repos?type=all&sort=full_name&direction=asc&per_page={PAGE_SIZE}&page={page}"
    )
}

fn publication_url(repository: &str) -> String {
    format!("https://api.github.com/repos/{repository}/contents/marketplace.json")
}

fn repository_url(repository: &str) -> String {
    format!("https://api.github.com/repos/{repository}")
}

fn eligible_repository(entry: &Repository) -> Option<String> {
    let repository = format!("{ORGANIZATION}/{}", entry.name);
    (entry.owner.login == ORGANIZATION
        && entry.full_name == repository
        && valid_repository(&repository)
        && !entry.archived
        && !entry.disabled
        && entry.topics.iter().any(|topic| topic == PLUGIN_TOPIC))
    .then_some(repository)
}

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

fn valid_repository(value: &str) -> bool {
    value.strip_prefix("alexandrie-dev/").is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 100
            && name != "."
            && name != ".."
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    })
}

fn file_url(listing: &MarketplaceListing, path: &str) -> String {
    // Repository and commit were validated by read_listings; runtime paths by install_snapshot.
    format!(
        "https://api.github.com/repos/{}/contents/{path}?ref={}",
        listing.repository, listing.commit
    )
}

fn valid_publication(item: &MarketplaceListing, repository: &str) -> bool {
    linux::valid_id(&item.id)
        && valid_repository(&item.repository)
        && item.repository.eq_ignore_ascii_case(repository)
        && !item.name.trim().is_empty()
        && semver::Version::parse(&item.version).is_ok()
        && valid_hex(&item.commit, 40)
        && valid_digest(&item.digest)
        && item
            .previous_digests
            .iter()
            .all(|old| valid_digest(old) && old != &item.digest)
}

fn read_listings(
    download: &mut impl FnMut(&str, u64) -> Result<Vec<u8>, String>,
) -> Result<MarketplaceDiscovery, String> {
    let mut repositories = Vec::new();
    let mut seen = HashSet::new();
    let mut complete = false;
    for page in 1..=MAX_PAGES {
        let bytes = download(&organization_url(page), ORG_PAGE_MAX)
            .map_err(|_| "Could not check the plugin repositories in alexandrie-dev. Try again when GitHub is reachable.")?;
        let entries: Vec<Repository> = serde_json::from_slice(&bytes)
            .map_err(|_| "GitHub returned an invalid organization repository list.")?;
        if entries.len() > PAGE_SIZE {
            return Err("GitHub returned an oversized organization repository page.".into());
        }
        let last = entries.len() < PAGE_SIZE;
        for entry in entries {
            if let Some(repository) = eligible_repository(&entry) {
                if seen.insert(repository.to_ascii_lowercase()) {
                    repositories.push(repository);
                }
            }
        }
        if last {
            complete = true;
            break;
        }
    }
    if !complete {
        return Err("The organization repository list is too large to check completely.".into());
    }
    let mut listings = Vec::new();
    let mut warnings = Vec::new();
    for repository in repositories {
        let publication = download(&publication_url(&repository), PUBLICATION_MAX)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<MarketplaceListing>(&bytes).ok());
        match publication {
            Some(mut item) if valid_publication(&item, &repository) => {
                // The organization response determines the source, never a self-claimed URL.
                item.repository = repository;
                listings.push(item);
            }
            _ => warnings.push(format!("Could not read a valid publication in {repository}. Check for updates after its publisher fixes marketplace.json.")),
        }
    }
    let mut counts = HashMap::new();
    for item in &listings {
        *counts.entry(item.id.clone()).or_insert(0) += 1;
    }
    listings.retain(|item| counts[&item.id] == 1);
    for (id, count) in counts {
        if count > 1 {
            warnings.push(format!("Multiple repositories publish plugin {id}. It is unavailable until its publishers resolve the conflicting ID."));
        }
    }
    listings.sort_by(|left, right| left.id.cmp(&right.id));
    warnings.sort();
    Ok(MarketplaceDiscovery { listings, warnings })
}

fn github_download(url: &str, limit: u64, token: &mut Option<String>) -> Result<Vec<u8>, String> {
    if url.contains("/contents/") {
        crate::github_download::download_github_plugin_file(url, limit, token)
    } else {
        crate::github_download::download_github_plugin_json(url, limit, token)
    }
}

pub(super) fn list() -> Result<MarketplaceDiscovery, String> {
    let mut token = crate::github_download::github_token(|| false);
    read_listings(&mut |url, limit| github_download(url, limit, &mut token))
}

pub(super) fn cover(release: &MarketplaceRelease) -> Result<Vec<u8>, String> {
    let mut token = crate::github_download::github_token(|| false);
    read_cover(release, |url, limit| {
        github_download(url, limit, &mut token)
    })
}

fn read_cover(
    release: &MarketplaceRelease,
    mut download: impl FnMut(&str, u64) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    if !linux::valid_id(&release.id)
        || !valid_repository(&release.repository)
        || !valid_hex(&release.commit, 40)
    {
        return Err("The Marketplace cover source is invalid.".into());
    }
    // Optional media only needs this source's eligibility. Executable installation still
    // re-enumerates the organization and revalidates the full publication.
    let entry: Repository = serde_json::from_slice(&download(
        &repository_url(&release.repository),
        ORG_PAGE_MAX,
    )?)
    .map_err(|_| "GitHub returned an invalid plugin repository.")?;
    if eligible_repository(&entry).as_deref() != Some(release.repository.as_str()) {
        return Err("This repository is no longer an official plugin source.".into());
    }
    let url = format!(
        "https://api.github.com/repos/{}/contents/marketplace-cover.webp?ref={}",
        release.repository, release.commit
    );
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
    let mut token = crate::github_download::github_token(|| false);
    install_with(
        profile,
        release,
        installed_digest,
        repair_rejected,
        approved_permissions,
        |url, limit| github_download(url, limit, &mut token),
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
        .listings
        .into_iter()
        .find(|listing| listing.id == release.id)
        .ok_or("This plugin is no longer in the Marketplace. Check for updates.")?;
    if listing.version != release.version
        || listing.repository != release.repository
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
        let url = file_url(&listing, path);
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
#[path = "marketplace_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "marketplace_live_tests.rs"]
mod live_tests;
