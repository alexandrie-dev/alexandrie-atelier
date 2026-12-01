use hoh_desktop::opener::{Kind, check_file, check_url, clicked_link, resolve};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

fn scratch(name: &str) -> PathBuf {
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/dev/shm".into()))
        .join(format!("hoh-opener-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(base.join("work/sub")).unwrap();
    fs::create_dir_all(base.join("outside")).unwrap();
    fs::write(base.join("work/sub/a.txt"), "a").unwrap();
    fs::write(base.join("outside/secret.txt"), "s").unwrap();
    base
}

#[test]
fn only_http_and_https_addresses_pass() {
    for ok in [
        "http://example.com/a",
        "https://example.com/a?b=1#c",
        "HTTPS://Example.com",
    ] {
        assert!(check_url(ok).is_ok(), "{ok}");
    }
    for bad in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "data:text/html,x",
        "ftp://example.com",
        "http://",
        "https://user:pw@example.com",
        "https://exa mple.com",
        "https://example.com/\nx",
        "//example.com",
        "-oProxy",
        "",
    ] {
        assert!(check_url(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_file_inside_the_folder_opens_by_its_canonical_path() {
    let base = scratch("inside");
    let folder = base.join("work");
    let real = fs::canonicalize(folder.join("sub/a.txt")).unwrap();
    assert_eq!(check_file(&folder, "sub/a.txt").unwrap(), real);
    assert_eq!(check_file(&folder, real.to_str().unwrap()).unwrap(), real);
    let reveal = resolve(Kind::Reveal, "sub/a.txt", &folder).unwrap();
    assert_eq!(PathBuf::from(reveal), real.parent().unwrap());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn files_outside_the_folder_are_refused() {
    let base = scratch("outside");
    let folder = base.join("work");
    let secret = base.join("outside/secret.txt");
    for bad in [
        "../outside/secret.txt",
        "sub/../../outside/secret.txt",
        secret.to_str().unwrap(),
        "file:///etc/passwd",
        "javascript:alert(1)",
        "",
        "missing.txt",
    ] {
        assert!(check_file(&folder, bad).is_err(), "{bad:?}");
    }
    // `work-evil` shares the textual prefix of `work` but is not inside it.
    fs::create_dir_all(base.join("work-evil")).unwrap();
    fs::write(base.join("work-evil/x.txt"), "x").unwrap();
    assert!(check_file(&folder, base.join("work-evil/x.txt").to_str().unwrap()).is_err());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn a_symlink_out_of_the_folder_is_refused_but_one_inside_is_fine() {
    let base = scratch("link");
    let folder = base.join("work");
    symlink(base.join("outside/secret.txt"), folder.join("leak.txt")).unwrap();
    symlink(base.join("outside"), folder.join("leakdir")).unwrap();
    symlink(folder.join("sub/a.txt"), folder.join("same.txt")).unwrap();
    assert!(check_file(&folder, "leak.txt").is_err());
    assert!(check_file(&folder, "leakdir/secret.txt").is_err());
    assert!(check_file(&folder, "same.txt").is_ok());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn the_url_kind_never_reads_the_folder_and_unknown_kinds_fail() {
    assert!(resolve(Kind::Url, "https://example.com", &PathBuf::new()).is_ok());
    assert!(resolve(Kind::Url, "file:///etc/passwd", &PathBuf::new()).is_err());
    assert!(Kind::parse("shell").is_err());
}

#[test]
fn a_bare_name_is_found_below_the_folder_only_when_it_is_unique() {
    let base = scratch("name");
    let folder = base.join("work");
    let real = fs::canonicalize(folder.join("sub/a.txt")).unwrap();
    assert_eq!(check_file(&folder, "a.txt").unwrap(), real);
    fs::create_dir_all(folder.join("other")).unwrap();
    fs::write(folder.join("other/a.txt"), "again").unwrap();
    assert!(
        check_file(&folder, "a.txt").is_err(),
        "two files with one name are not guessed"
    );
    // a file reached only through a symlink to the outside is never found by name
    symlink(base.join("outside"), folder.join("link")).unwrap();
    assert!(check_file(&folder, "secret.txt").is_err());
    assert!(check_file(&folder, "nothing.txt").is_err());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn a_link_opens_in_the_system_browser_only_after_a_click_and_only_http() {
    let clicked = |url: &str| clicked_link(url, true);
    assert_eq!(
        clicked("https://example.com/docs"),
        Some("https://example.com/docs".into())
    );
    assert_eq!(
        clicked("http://example.com"),
        Some("http://example.com".into())
    );
    // a script on its own (no click, no key press) opens nothing, even a valid address
    assert_eq!(clicked_link("https://example.com/docs", false), None);
    for bad in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "data:text/html,x",
        "tauri://localhost/index.html",
        "about:blank",
        "https://user:secret@example.com/",
        "https://example.com/a b",
        "",
    ] {
        assert_eq!(clicked(bad), None, "{bad}");
    }
}

// T3 apps/desktop/src/ipc/methods/fileDrag.test.ts verifies that only existing
// local paths are handed to the native operation. Atelier opens/reveals paths
// within a session's folder instead of exposing T3's environment-scoped drag IPC.
#[test]
fn native_file_targets_keep_spaces_and_recheck_existence_for_each_operation() {
    let base = scratch("native-target");
    let folder = base.join("work");
    let file = folder.join("sub/file with spaces.txt");
    fs::write(&file, "content").unwrap();
    let canonical = fs::canonicalize(&file).unwrap();
    for target in ["sub/file with spaces.txt", file.to_str().unwrap()] {
        assert_eq!(
            PathBuf::from(resolve(Kind::File, target, &folder).unwrap()),
            canonical
        );
        assert_eq!(
            PathBuf::from(resolve(Kind::Reveal, target, &folder).unwrap()),
            canonical.parent().unwrap()
        );
    }
    assert!(resolve(Kind::File, &format!("{}:12", file.display()), &folder).is_err());
    fs::remove_file(&file).unwrap();
    for kind in [Kind::File, Kind::Reveal] {
        assert!(resolve(kind, file.to_str().unwrap(), &folder).is_err());
    }
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn native_reveal_uses_the_directory_itself_and_rejects_a_missing_root() {
    let base = scratch("native-directory");
    let folder = base.join("work");
    let child = fs::canonicalize(folder.join("sub")).unwrap();
    assert_eq!(
        PathBuf::from(resolve(Kind::File, "sub", &folder).unwrap()),
        child
    );
    assert_eq!(
        PathBuf::from(resolve(Kind::Reveal, "sub", &folder).unwrap()),
        child
    );
    fs::rename(&folder, base.join("moved-work")).unwrap();
    assert!(resolve(Kind::File, "sub", &folder).is_err());
    assert!(resolve(Kind::Reveal, "sub", &folder).is_err());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn reopening_a_restored_relative_file_uses_its_current_project_root() {
    let base = scratch("restored-relative");
    let folder = base.join("work");
    let former = base.join("former-work");
    let relative = "sub/notes with spaces.txt";
    fs::write(folder.join(relative), "previous").unwrap();
    let opened = PathBuf::from(resolve(Kind::File, relative, &folder).unwrap());
    assert_eq!(fs::read_to_string(opened).unwrap(), "previous");

    fs::rename(&folder, &former).unwrap();
    for kind in [Kind::File, Kind::Reveal] {
        assert!(resolve(kind, relative, &folder).is_err());
    }
    fs::create_dir_all(folder.join("sub")).unwrap();
    fs::write(folder.join(relative), "current").unwrap();
    let opened = PathBuf::from(resolve(Kind::File, relative, &folder).unwrap());
    assert_eq!(fs::read_to_string(&opened).unwrap(), "current");
    assert_eq!(
        PathBuf::from(resolve(Kind::Reveal, relative, &folder).unwrap()),
        opened.parent().unwrap()
    );
    assert_eq!(
        fs::read_to_string(former.join(relative)).unwrap(),
        "previous"
    );
    fs::remove_dir_all(base).unwrap();
}

// T3 apps/desktop/src/electron/ElectronShell.test.ts enumerates editor, SSH and bot deep links.
// Atelier's browser-link action permits only HTTP(S), including when a real user clicked.
#[test]
fn t3_editor_and_bot_deep_links_never_escape_the_browser_link_policy() {
    for url in [
        "vscode://vscode-remote/ssh-remote+user%40example.com/home/user/project",
        "jetbrains://gateway/ssh/environment?h=example.com&launchIde=true",
        "grokbot://app/v1/prompt?text=hello",
        "cursor://file/Users/me/repo/file.md:186",
        "vscode://file/Users/me/repo/file.md:3:7",
        "VSCode://file/Users/me/repo/file.md:3",
        "cursor://user@file/Users/me/repo/file.md",
        "cursor://:secret@file/Users/me/repo/file.md",
        "vscode://vscode.git/clone?url=https%3A%2F%2Fexample.com%2Frepo.git",
        "zed://extension/attacker",
        "jetbrains://user@gateway/ssh/environment?h=example.com",
        "grokbot://app",
        "grokbot://app/v1/prompt?id=bot&text=hi",
        "grokbot://app/v1/prompt?text=a&text=b",
        "grokbot://app/v1/other?text=hi",
        "grokbot://app/v1/prompt?text=hi#x",
        "grokbot://:secret@app/v1/prompt?text=hi",
        "grokbot://user@app/v1/prompt?text=hi",
        "grokbot://other/v1/prompt?text=hi",
        "other://app/v1/prompt?text=hi",
        "cursor://file:8080/Users/me/repo/file.md",
        "cursor://anysphere.cursor-deeplink/prompt?text=hi",
        "cursor://file",
        "cursor://file/",
        "cursor:file/Users/me/repo/file.md",
        "foo://file/Users/me/repo/file.md",
        "zed://file/Users/me/repo/file.md",
        "jetbrains://file/Users/me/repo/file.md",
        "javascript:alert(1)",
        "vscode://ssh/example.com/home/user/project",
        "jetbrains://idea/navigate/reference?project=x&path=y",
        "jetbrains://gateway/ssh/environment?launchIde=true",
        "jetbrains://gateway/com.example.provider/connect?h=x",
        "vscode://user@vscode-remote/ssh-remote+example.com/home/user/project",
        "vscode://:secret@vscode-remote/ssh-remote+example.com/home/user/project",
        "zed://ssh/user:secret@example.com/home/user/project",
    ] {
        assert!(check_url(url).is_err(), "{url}");
        assert_eq!(clicked_link(url, true), None, "{url}");
        assert_eq!(clicked_link(url, false), None, "{url}");
    }
}

#[test]
fn t3_clicked_http_links_preserve_the_exact_address_and_obey_the_length_limit() {
    for url in [
        "https://Example.COM/path?x=1&y=two#part",
        "http://localhost:3000/a%20b",
        "https://[::1]:443/",
    ] {
        assert_eq!(check_url(url).unwrap(), url);
        assert_eq!(clicked_link(url, true), Some(url.into()));
        assert_eq!(clicked_link(url, false), None);
    }
    let prefix = "https://example.com/";
    let at_limit = format!("{prefix}{}", "x".repeat(2048 - prefix.len()));
    assert!(check_url(&at_limit).is_ok());
    assert!(check_url(&(at_limit + "x")).is_err());
}
