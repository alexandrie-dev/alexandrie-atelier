//! A click-to-load HTTPS raster. Web content keeps its no-network CSP.

use std::{
    io::{self, Read, Seek},
    net::{IpAddr, ToSocketAddrs},
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use url::Url;

use crate::image_asset::{MAX_IMAGE_BYTES, RemoteImage, validate_remote_image};

const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

fn image_url(raw: &str) -> Result<Url, String> {
    if raw.len() > 4096 {
        return Err("The image address is too long.".into());
    }
    let mut url = Url::parse(raw).map_err(|_| "The image address is invalid.")?;
    if url.scheme() != "https"
        || url.domain().is_none_or(|host| !host.contains('.'))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return Err("Images must use a public HTTPS address.".into());
    }
    url.set_fragment(None);
    Ok(url)
}

fn public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => {
            let [first, second, ..] = ip.segments();
            matches!(first, 0x2000..=0x3ffe)
                && first != 0x2002
                && !(first == 0x2001 && (second <= 0x01ff || second == 0x0db8))
        }
    }
}

fn resolve(host: &str) -> Result<String, String> {
    let absolute = format!("{}.", host.trim_end_matches('.'));
    let addresses = (absolute.as_str(), 443)
        .to_socket_addrs()
        .map_err(|_| "The image host could not be resolved.")?;
    let mut pinned = Vec::new();
    for address in addresses {
        let address = address.ip();
        if !public_address(address) {
            return Err("Images must use a public HTTPS address.".into());
        }
        if pinned.len() < 8 && !pinned.contains(&address) {
            pinned.push(address);
        }
    }
    if pinned.is_empty() {
        return Err("The image host could not be resolved.".into());
    }
    let addresses = pinned
        .iter()
        .map(|address| match address {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        })
        .collect::<Vec<_>>()
        .join(",");
    Ok(format!("{host}:443:{addresses}"))
}

fn cap_output() -> io::Result<()> {
    let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
    // SAFETY: getrlimit initializes the limit on success before it is read.
    if unsafe { libc::getrlimit(libc::RLIMIT_FSIZE, limit.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: getrlimit succeeded.
    let mut limit = unsafe { limit.assume_init() };
    limit.rlim_cur = limit.rlim_cur.min(MAX_IMAGE_BYTES as libc::rlim_t);
    // SAFETY: limit is initialized and points to the child's output-file limit.
    if unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &limit) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn download(mut url: Url, deadline: Instant) -> Result<RemoteImage, String> {
    let host = url.domain().expect("validated HTTPS domain").to_owned();
    let resolved = resolve(&host)?;
    for _ in 0..=3 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let mut destination =
            tempfile::NamedTempFile::new().map_err(|_| "Could not prepare the image download.")?;
        let mut command = Command::new("/usr/bin/curl");
        command
            .env_clear()
            .args([
                "--disable",
                "--silent",
                "--globoff",
                "--noproxy",
                "*",
                "--proto",
                "=https",
                "--max-time",
                &format!("{:.3}", remaining.as_secs_f64().max(0.001)),
                "--max-filesize",
                &MAX_IMAGE_BYTES.to_string(),
                "--resolve",
                &resolved,
                "--user-agent",
                "Alexandrie Atelier/0.1 (interactive image viewer)",
                "--header",
                "Accept: image/png, image/jpeg, image/gif, image/webp",
                "--write-out",
                "%{http_code}\n%{content_type}\n%{redirect_url}",
                "--output",
            ])
            .arg(destination.path())
            .args(["--", url.as_str()])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: the pre-exec hook only invokes async-signal-safe resource limit operations.
        unsafe { command.pre_exec(cap_output) };
        let response = command
            .output()
            .map_err(|_| "Could not start the image download.")?;
        if !response.status.success() {
            return Err("The image download failed or exceeded its size or time limit.".into());
        }
        let report = std::str::from_utf8(&response.stdout)
            .map_err(|_| "Invalid image download response.")?;
        let mut parts = report.splitn(3, '\n');
        let status = parts.next().unwrap_or_default();
        let mime = parts.next().unwrap_or_default();
        if matches!(status, "301" | "302" | "303" | "307" | "308") {
            let redirect = image_url(parts.next().unwrap_or_default())?;
            if redirect.domain() != Some(host.as_str()) {
                return Err("The image address redirects to a different host.".into());
            }
            url = redirect;
            continue;
        }
        if status != "200" {
            return Err(format!("The image host returned HTTP {status}."));
        }
        destination
            .rewind()
            .map_err(|_| "Could not read the downloaded image.")?;
        let mut bytes = Vec::new();
        destination
            .take(MAX_IMAGE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Could not read the downloaded image.")?;
        return validate_remote_image(bytes, mime);
    }
    Err("The image download timed out or redirected too many times.".into())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn read_remote_image(
    window: tauri::WebviewWindow,
    url: String,
) -> Result<RemoteImage, String> {
    if window.label() != "main" || !window.is_focused().unwrap_or(false) {
        return Err("External images can be loaded from the active main window.".into());
    }
    tauri::async_runtime::spawn_blocking(image_loader(&url)?)
        .await
        .map_err(|_| "The image download was interrupted.".to_owned())?
}

/// The native shell checks that its main window is focused before scheduling a download.
pub(crate) fn image_loader(
    raw: &str,
) -> Result<impl FnOnce() -> Result<RemoteImage, String> + Send + 'static, String> {
    let url = image_url(raw)?;
    static LOADING: AtomicBool = AtomicBool::new(false);
    if LOADING.swap(true, Ordering::AcqRel) {
        return Err("Another image is loading. Try again in a moment.".into());
    }
    struct DownloadSlot;
    impl Drop for DownloadSlot {
        fn drop(&mut self) {
            LOADING.store(false, Ordering::Release);
        }
    }
    let slot = DownloadSlot;
    let deadline = Instant::now() + FETCH_TIMEOUT;
    Ok(move || {
        let (send, receive) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("atelier-image-download".to_owned())
            .spawn(move || {
                // getaddrinfo cannot be cancelled. Retain the slot until the worker
                // exits so repeated deadlines never leave extra resolvers running.
                let _slot = slot;
                let _ = send.send(download(url, deadline));
            })
            .map_err(|_| "Could not start the image download.")?;
        receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => "The image download timed out.",
                RecvTimeoutError::Disconnected => "The image download was interrupted.",
            })?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_https_names_are_allowed() {
        assert!(image_url("https://upload.wikimedia.org/wikipedia/commons/file.png#v").is_ok());
        for url in [
            "file:///tmp/test.png",
            "http://example.test/test.png",
            "https://localhost/test.png",
            "https://127.0.0.1/test.png",
            "https://[::1]/test.png",
            "https://user@example.test/test.png",
            "https://example.test:444/test.png",
        ] {
            assert!(image_url(url).is_err(), "{url}");
        }
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "100.100.100.200",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.0.1",
            "::ffff:127.0.0.1",
            "fe80::1",
            "fd00::1",
            "2002:7f00:1::",
            "2001:db8::1",
        ] {
            assert!(!public_address(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "93.184.216.34", "2606:4700:4700::1111"] {
            assert!(public_address(ip.parse().unwrap()), "{ip}");
        }
    }
}
