use crate::Issue;
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};

const MANIFEST: &str = "hoh-package.json";
const MANIFEST_LIMIT: u64 = 32 * 1024;
const ENTRY_LIMIT: u64 = 1024 * 1024;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageReport {
    pub format_version: u32,
    pub ok: bool,
    pub id: String,
    pub path: PathBuf,
    pub entry: String,
    pub digest: String,
}

pub fn pack_package(path: &Path) -> Result<PackageReport, Issue> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| issue("package_path", "Choose an existing package folder."))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(issue("package_path", "Choose an existing package folder."));
    }
    let root = path.canonicalize().map_err(|_| {
        issue(
            "package_path",
            "The package folder could not be opened safely.",
        )
    })?;
    let manifest_path = root.join(MANIFEST);
    let manifest_bytes = read_regular(&manifest_path, MANIFEST_LIMIT, MANIFEST)?;
    let mut manifest: Value = serde_json::from_slice(&manifest_bytes).map_err(|_| {
        issue(
            "manifest_json",
            "hoh-package.json must contain valid UTF-8 JSON.",
        )
    })?;
    let object = manifest.as_object_mut().ok_or_else(|| {
        issue(
            "manifest_shape",
            "The package manifest must be a JSON object.",
        )
    })?;
    if !only_keys(
        object,
        &[
            "formatVersion",
            "id",
            "version",
            "digest",
            "logo",
            "ui",
            "requestedPermissions",
            "contributes",
            "requires",
        ],
    ) || object
        .get("digest")
        .is_some_and(|digest| !digest.is_string())
        || object.get("logo").is_some_and(|logo| !logo.is_string())
        || !object
            .get("ui")
            .and_then(Value::as_object)
            .is_some_and(|value| only_keys(value, &["entry"]))
        || !object
            .get("requestedPermissions")
            .and_then(Value::as_object)
            .is_some_and(|value| only_keys(value, &["ui"]))
        || !object
            .get("contributes")
            .and_then(Value::as_object)
            .is_some_and(|value| only_keys(value, &["ui"]))
        || !object
            .get("requires")
            .and_then(Value::as_object)
            .is_some_and(|requires| {
                only_keys(requires, &["services"])
                    && requires
                        .get("services")
                        .and_then(Value::as_object)
                        .is_some_and(|services| {
                            only_keys(services, &["ui"])
                                && services
                                    .get("ui")
                                    .and_then(Value::as_object)
                                    .is_some_and(|ui| only_keys(ui, &["protocolVersions"]))
                        })
            })
    {
        return Err(issue(
            "manifest_shape",
            "The manifest contains unsupported fields.",
        ));
    }
    if object.get("formatVersion").and_then(Value::as_u64) != Some(2) {
        return Err(issue(
            "manifest_format",
            "The package must use formatVersion 2.",
        ));
    }
    let id = string_field(object, "id")?.to_owned();
    if !valid_id(&id) || root.file_name().and_then(|name| name.to_str()) != Some(id.as_str()) {
        return Err(issue(
            "package_id",
            "The package folder name must match its lowercase plugin ID.",
        ));
    }
    let version = string_field(object, "version")?.to_owned();
    if !valid_semver(&version) {
        return Err(issue(
            "package_version",
            "version must be a valid SemVer version.",
        ));
    }
    let entry = object
        .get("ui")
        .and_then(Value::as_object)
        .and_then(|ui| ui.get("entry"))
        .and_then(Value::as_str)
        .ok_or_else(|| issue("ui_entry", "External UI packages must declare ui.entry."))?
        .to_owned();
    let permissions = object
        .get("requestedPermissions")
        .and_then(Value::as_object)
        .and_then(|permissions| permissions.get("ui"))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            issue(
                "ui_permissions",
                "requestedPermissions.ui must be an array.",
            )
        })?;
    let mut permission_names = Vec::with_capacity(permissions.len());
    for permission in permissions {
        permission_names.push(
            permission
                .as_str()
                .ok_or_else(|| issue("ui_permissions", "UI permission names must be strings."))?,
        );
    }
    let protocol_versions = object
        .get("requires")
        .and_then(Value::as_object)
        .and_then(|requires| requires.get("services"))
        .and_then(Value::as_object)
        .and_then(|services| services.get("ui"))
        .and_then(Value::as_object)
        .and_then(|ui| ui.get("protocolVersions"))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            issue(
                "ui_protocol",
                "requires.services.ui.protocolVersions must be an array.",
            )
        })?;
    let mut protocols = Vec::with_capacity(protocol_versions.len());
    for protocol in protocol_versions {
        protocols.push(
            protocol
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| {
                    issue(
                        "ui_protocol",
                        "UI protocol versions must be positive integers.",
                    )
                })?,
        );
    }
    let ui_contributions = object
        .get("contributes")
        .and_then(Value::as_object)
        .and_then(|contributes| contributes.get("ui"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            issue(
                "ui_contribution",
                "contributes.ui must describe the plugin UI.",
            )
        })?;
    validate_contract(&permission_names, &protocols, ui_contributions)?;

    let entry_path = safe_entry(&root, &entry)?;
    let entry_bytes = read_regular(&entry_path, ENTRY_LIMIT, "The UI entry")?;
    let source = std::str::from_utf8(&entry_bytes).map_err(|_| {
        issue(
            "ui_entry_encoding",
            "The UI entry must be UTF-8 JavaScript.",
        )
    })?;
    if source.contains('\0')
        || source.contains("<!--")
        || source.to_ascii_lowercase().contains("</script")
    {
        return Err(issue(
            "ui_entry_content",
            "The UI entry contains markup that must be escaped in JavaScript.",
        ));
    }
    let digest = format!("sha256:{}", hex(&Sha256::digest(&entry_bytes)));
    object.insert("digest".into(), Value::String(digest.clone()));
    let mut output = serde_json::to_vec_pretty(&manifest).map_err(|_| {
        issue(
            "manifest_json",
            "The package manifest could not be serialized.",
        )
    })?;
    output.push(b'\n');
    if output.len() as u64 > MANIFEST_LIMIT {
        return Err(issue(
            "manifest_size",
            "hoh-package.json exceeds the 32 KiB limit.",
        ));
    }
    let mut temporary = tempfile::NamedTempFile::new_in(&root).map_err(|_| {
        issue(
            "manifest_write",
            "A temporary manifest could not be created.",
        )
    })?;
    temporary
        .write_all(&output)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|_| {
            issue(
                "manifest_write",
                "The finalized manifest could not be written.",
            )
        })?;
    temporary.persist(&manifest_path).map_err(|_| {
        issue(
            "manifest_write",
            "The finalized manifest could not be installed atomically.",
        )
    })?;

    let verified: Value =
        serde_json::from_slice(&read_regular(&manifest_path, MANIFEST_LIMIT, MANIFEST)?).map_err(
            |_| {
                issue(
                    "manifest_verify",
                    "The finalized manifest could not be verified.",
                )
            },
        )?;
    let verified_entry = verified
        .get("ui")
        .and_then(Value::as_object)
        .and_then(|ui| ui.get("entry"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            issue(
                "manifest_verify",
                "The finalized UI entry could not be verified.",
            )
        })?;
    let verified_bytes = read_regular(
        &safe_entry(&root, verified_entry)?,
        ENTRY_LIMIT,
        "The UI entry",
    )?;
    let verified_digest = format!("sha256:{}", hex(&Sha256::digest(&verified_bytes)));
    if verified.get("digest").and_then(Value::as_str) != Some(verified_digest.as_str()) {
        return Err(issue(
            "digest_verify",
            "The finalized package failed its SHA-256 verification.",
        ));
    }
    Ok(PackageReport {
        format_version: 1,
        ok: true,
        id: id.into(),
        path: root,
        entry,
        digest,
    })
}

fn validate_contract(
    permissions: &[&str],
    protocols: &[u32],
    contributions: &Map<String, Value>,
) -> Result<(), Issue> {
    let pages = contributions.get("pages");
    let panel = contributions.get("chatPanel");
    if pages.is_some() && panel.is_none() {
        if contributions.len() != 1 {
            return Err(issue(
                "ui_contract",
                "A page package cannot mix UI contribution types.",
            ));
        }
        let pages = pages
            .and_then(Value::as_array)
            .filter(|pages| pages.len() == 1)
            .ok_or_else(|| {
                issue(
                    "ui_contract",
                    "A page package must declare exactly one page.",
                )
            })?;
        let page = pages[0]
            .as_object()
            .ok_or_else(|| issue("ui_contract", "The page contribution is invalid."))?;
        if !only_keys(
            page,
            &["id", "name", "handler", "stateSchema", "sidebarLabel"],
        ) {
            return Err(issue(
                "ui_contract",
                "The page contribution contains unsupported fields.",
            ));
        }
        if page.get("id").and_then(Value::as_str) != Some("main")
            || page.get("handler").and_then(Value::as_str) != Some("mount")
            || !page
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(valid_label)
        {
            return Err(issue(
                "ui_contract",
                "The page must declare id main, handler mount, and a valid name.",
            ));
        }
        let sidebar = page.get("sidebarLabel");
        if sidebar.is_some_and(|label| !label.as_str().is_some_and(valid_label)) {
            return Err(issue(
                "ui_contract",
                "sidebarLabel must be a valid non-empty label.",
            ));
        }
        let expected = match protocols {
            [1] => Some(&["page"][..]),
            [4] => Some(&["page", "secretary"][..]),
            [5] => Some(&["page", "secretaryChat"][..]),
            [6] => Some(&["page", "secretaryChat", "storage", "reportPreview"][..]),
            _ => None,
        };
        let permissions_match = |expected: &[&str]| {
            permissions.len() == expected.len()
                && expected.iter().all(|name| permissions.contains(name))
        };
        if sidebar.is_none() {
            if protocols != [1] || !permissions_match(&["page"]) {
                return Err(issue(
                    "ui_contract",
                    "A standalone page requires UI protocol 1 and only the page permission.",
                ));
            }
        } else if !expected.is_some_and(permissions_match) {
            return Err(issue(
                "ui_contract",
                "Workspace permissions must match the declared UI protocol version.",
            ));
        }
        return Ok(());
    }
    if panel.is_some() && pages.is_none() {
        if contributions.len() != 1
            || protocols != [2]
            || !matches_permissions(
                permissions,
                &["sidebar", "chatPanel", "reviewQueue", "openChat"],
            )
        {
            return Err(issue(
                "ui_contract",
                "A chat panel requires UI protocol 2 and its four declared permissions.",
            ));
        }
        let panel = panel
            .and_then(Value::as_object)
            .ok_or_else(|| issue("ui_contract", "The chat panel contribution is invalid."))?;
        if !only_keys(panel, &["title", "sidebarLabel"]) {
            return Err(issue(
                "ui_contract",
                "The chat panel contribution contains unsupported fields.",
            ));
        }
        if !panel
            .get("title")
            .and_then(Value::as_str)
            .is_some_and(valid_label)
            || !panel
                .get("sidebarLabel")
                .and_then(Value::as_str)
                .is_some_and(valid_label)
        {
            return Err(issue(
                "ui_contract",
                "A chat panel must declare valid title and sidebarLabel values.",
            ));
        }
        return Ok(());
    }
    Err(issue(
        "ui_contract",
        "The package must match a supported page or chat panel UI contract.",
    ))
}

fn matches_permissions(actual: &[&str], expected: &[&str]) -> bool {
    actual.len() == expected.len() && expected.iter().all(|name| actual.contains(name))
}

fn only_keys(object: &Map<String, Value>, allowed: &[&str]) -> bool {
    object.keys().all(|key| allowed.contains(&key.as_str()))
}

fn valid_label(value: &str) -> bool {
    value == value.trim()
        && !value.is_empty()
        && value.chars().count() <= 80
        && !value.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

fn valid_semver(version: &str) -> bool {
    let (main_and_pre, build) = version
        .split_once('+')
        .map_or((version, None), |(main, build)| (main, Some(build)));
    if build.is_some_and(|value| !identifiers(value, false)) {
        return false;
    }
    let (main, pre) = main_and_pre
        .split_once('-')
        .map_or((main_and_pre, None), |(main, pre)| (main, Some(pre)));
    if pre.is_some_and(|value| !identifiers(value, true)) {
        return false;
    }
    let mut numbers = main.split('.');
    numbers.clone().count() == 3
        && numbers.all(|number| {
            !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
                && (number == "0" || !number.starts_with('0'))
        })
}

fn identifiers(value: &str, reject_numeric_zeroes: bool) -> bool {
    !value.is_empty()
        && value.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && (!reject_numeric_zeroes
                    || !part.bytes().all(|byte| byte.is_ascii_digit())
                    || part == "0"
                    || !part.starts_with('0'))
        })
}

fn safe_entry(root: &Path, entry: &str) -> Result<PathBuf, Issue> {
    let path = Path::new(entry);
    if path.as_os_str().is_empty()
        || entry.contains('\\')
        || entry.split('/').any(|part| matches!(part, "" | "." | ".."))
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(issue(
            "ui_entry_path",
            "ui.entry must stay inside the package folder.",
        ));
    }
    let mut current = root.to_path_buf();
    for component in path.components() {
        let Component::Normal(name) = component else {
            unreachable!()
        };
        current.push(name);
        let metadata = fs::symlink_metadata(&current)
            .map_err(|_| issue("ui_entry_missing", "The UI entry is missing or unreadable."))?;
        if metadata.file_type().is_symlink() {
            return Err(issue(
                "ui_entry_symlink",
                "ui.entry cannot use symbolic links.",
            ));
        }
    }
    Ok(current)
}

fn read_regular(path: &Path, limit: u64, label: &str) -> Result<Vec<u8>, Issue> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| issue("package_file", format!("{label} is missing or unreadable.")))?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || !single_link(&metadata)
        || metadata.len() > limit
    {
        return Err(issue(
            "package_file",
            format!("{label} must be a single-link regular file within the size limit."),
        ));
    }
    fs::read(path).map_err(|_| issue("package_file", format!("{label} is missing or unreadable.")))
}

fn string_field<'a>(object: &'a Map<String, Value>, field: &str) -> Result<&'a str, Issue> {
    object
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| issue("manifest_field", format!("{field} must be a string.")))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize] as char);
        result.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    result
}

fn single_link(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink() == 1
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

fn issue(code: &str, message: impl Into<String>) -> Issue {
    Issue::new(code, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn synthetic_package() -> tempfile::TempDir {
        let parent = tempfile::tempdir().unwrap();
        let package = parent.path().join("synthetic-page");
        fs::create_dir(&package).unwrap();
        fs::create_dir(package.join("dist")).unwrap();
        fs::write(
            package.join("dist/ui.js"),
            b"export function mount(root) { root.textContent = 'synthetic'; }\n",
        )
        .unwrap();
        fs::write(
            package.join(MANIFEST),
            r#"{
  "formatVersion": 2,
  "id": "synthetic-page",
  "logo": "data:image/svg+xml;base64,PHN2Zy8+",
  "version": "1.0.0",
  "ui": { "entry": "dist/ui.js" },
  "requestedPermissions": { "ui": ["page"] },
  "contributes": { "ui": { "pages": [{ "id": "main", "name": "Synthetic", "handler": "mount" }] } },
  "requires": { "services": { "ui": { "protocolVersions": [1] } } }
}"#,
        )
        .unwrap();
        // Keep the parent alive for the lifetime of the returned folder.
        parent
    }

    #[test]
    fn pack_writes_and_verifies_the_entry_digest_for_a_synthetic_package() {
        let parent = synthetic_package();
        let package = parent.path().join("synthetic-page");
        let report = pack_package(&package).unwrap();
        let manifest: Value =
            serde_json::from_slice(&fs::read(package.join(MANIFEST)).unwrap()).unwrap();
        let bytes = fs::read(package.join("dist/ui.js")).unwrap();
        assert!(report.ok);
        assert_eq!(report.id, "synthetic-page");
        assert_eq!(manifest["logo"], "data:image/svg+xml;base64,PHN2Zy8+");
        assert_eq!(
            manifest["digest"],
            format!("sha256:{}", hex(&Sha256::digest(bytes)))
        );
    }

    #[test]
    fn pack_rejects_bad_manifests_and_entry_traversal_without_rewriting_them() {
        let parent = synthetic_package();
        let package = parent.path().join("synthetic-page");
        let manifest_path = package.join(MANIFEST);
        let original = fs::read(&manifest_path).unwrap();
        fs::write(&manifest_path, b"{").unwrap();
        assert_eq!(pack_package(&package).unwrap_err().code, "manifest_json");
        fs::write(&manifest_path, &original).unwrap();
        let mut manifest: Value = serde_json::from_slice(&original).unwrap();
        manifest["ui"]["entry"] = "../outside.js".into();
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let invalid = fs::read(&manifest_path).unwrap();
        assert_eq!(pack_package(&package).unwrap_err().code, "ui_entry_path");
        assert_eq!(fs::read(&manifest_path).unwrap(), invalid);
    }
}
