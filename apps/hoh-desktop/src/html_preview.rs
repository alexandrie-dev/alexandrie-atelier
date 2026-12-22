//! Short-lived, conversation-bound HTML snapshots for sandboxed frames.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use url::Url;

#[cfg(all(target_os = "macos", feature = "desktop"))]
mod macos;
#[cfg(all(target_os = "macos", feature = "desktop"))]
pub use macos::create_main_window;

const SCHEME: &str = "hoh-preview";
const LIMIT: usize = 12;
const TTL: Duration = Duration::from_secs(15 * 60);
pub(crate) const CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";
#[cfg(feature = "desktop")]
const PERMISSIONS: &str =
    "clipboard-read=(), clipboard-write=(), camera=(), microphone=(), geolocation=()";
const LAYOUT: &str = include_str!("html_preview/layout.html");
#[cfg(any(feature = "desktop", test))]
const NOT_FOUND: &[u8] = b"<!doctype html><meta charset=\"utf-8\"><p>Preview unavailable. Reload the preview.</p><script>window.parent.postMessage('hoh-preview-unavailable','*')</script>";

struct Document {
    token: String,
    body: String,
    inserted: Instant,
}

#[derive(Clone, Default)]
pub struct HtmlPreviews(Arc<Mutex<VecDeque<Document>>>);

impl HtmlPreviews {
    pub fn store(&self, mut body: String) -> Result<String, String> {
        // Keep the original doctype and document markup intact. The browser
        // runs the layout bridge at the end of the sandboxed document.
        body.push_str(LAYOUT);
        self.issue(body)
    }

    /// The agent publishes a snapshot, never a path for the WebView to read.
    /// Its digest covers both the conversation and the exact bootstrapped bytes.
    #[cfg(unix)]
    pub(crate) fn visual(
        &self,
        engine_home: &std::path::Path,
        session: &str,
        attachment_id: &str,
    ) -> Result<String, String> {
        use sha2::{Digest, Sha256};
        use std::{fs, io::Read, os::unix::fs::OpenOptionsExt};

        const UNAVAILABLE: &str = "This visual is unavailable.";
        const LIMIT: u64 = 25 * 1024 * 1024;
        let digest = attachment_id
            .strip_prefix("html-")
            .filter(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))
            .ok_or(UNAVAILABLE)?;
        let dir = engine_home.join("visuals");
        if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return Err(UNAVAILABLE.into());
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(format!("{attachment_id}.html")))
            .map_err(|_| UNAVAILABLE)?;
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
        {
            return Err(UNAVAILABLE.into());
        }
        let mut body = String::new();
        file.take(LIMIT + 1)
            .read_to_string(&mut body)
            .map_err(|_| UNAVAILABLE)?;
        let hash = Sha256::new()
            .chain_update(session.as_bytes())
            .chain_update([0])
            .chain_update(body.as_bytes())
            .finalize();
        if body.len() as u64 > LIMIT || hoh_protocol::approval::hex(&hash[..16]) != digest {
            return Err(UNAVAILABLE.into());
        }
        // The T3 visual bootstrap already manages sizing, themes and shortcuts.
        self.issue(body)
    }

    fn issue(&self, body: String) -> Result<String, String> {
        let mut bytes = [0; 24];
        getrandom::fill(&mut bytes).map_err(|_| "The preview could not be created.")?;
        let token = hoh_protocol::approval::hex(&bytes);
        let mut cache = self.0.lock().map_err(|_| "The preview is unavailable.")?;
        cache.retain(|doc| doc.inserted.elapsed() < TTL);
        while cache.len() >= LIMIT {
            cache.pop_front();
        }
        cache.push_back(Document {
            token: token.clone(),
            body,
            inserted: Instant::now(),
        });
        Ok(format!("{SCHEME}://localhost/{token}"))
    }

    /// Only the main process' preview protocol handler can request a document.
    #[cfg(feature = "electron")]
    pub(crate) fn document(&self, raw: &str) -> Option<String> {
        let url = Url::parse(raw).ok()?;
        let key = token(&url)?;
        if raw != format!("{SCHEME}://localhost/{key}") {
            return None;
        }
        String::from_utf8(self.get(key)?).ok()
    }

    fn get(&self, token: &str) -> Option<Vec<u8>> {
        let cache = self.0.lock().ok()?;
        cache
            .iter()
            .find(|doc| doc.token == token && doc.inserted.elapsed() < TTL)
            .map(|doc| doc.body.as_bytes().to_vec())
    }
}

fn token(url: &Url) -> Option<&str> {
    let path = url.path().strip_prefix('/')?;
    (url.scheme() == SCHEME
        && url.host_str() == Some("localhost")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && path.len() == 48
        && path
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')))
    .then_some(path)
}

pub fn navigation_allowed(url: &Url) -> bool {
    token(url).is_some()
}

#[cfg(any(target_os = "macos", test))]
fn preview_action_allowed(source: Option<&Url>, destination: Option<&Url>, subframe: bool) -> bool {
    if let Some(source) = source.filter(|url| url.scheme() == SCHEME) {
        // Allow a preview to navigate between anchors in its own document.
        return subframe && token(source).is_some() && destination.and_then(token) == token(source);
    }
    if let Some(destination) = destination.filter(|url| url.scheme() == SCHEME) {
        return subframe && token(destination).is_some();
    }
    true
}

#[cfg(all(target_os = "linux", feature = "desktop"))]
pub fn install(view: &webkit2gtk::WebView, previews: HtmlPreviews) {
    use gtk::gio::MemoryInputStream;
    use gtk::glib::{Bytes, prelude::*};
    use soup::{MessageHeaders, MessageHeadersType};
    use webkit2gtk::{
        PolicyDecisionExt, PolicyDecisionType, ResponsePolicyDecision, ResponsePolicyDecisionExt,
        SecurityManagerExt, URIRequestExt, URISchemeRequestExt, URISchemeResponse,
        URISchemeResponseExt, WebContextExt, WebViewExt,
    };

    let Some(context) = view.context() else {
        return;
    };
    let Some(security) = context.security_manager() else {
        return;
    };
    security.register_uri_scheme_as_secure(SCHEME);
    let owner = view.downgrade();
    // Register with WebKit, outside Tauri's local-origin command capability set.
    context.register_uri_scheme(SCHEME, move |request| {
        let document = if owner
            .upgrade()
            .is_some_and(|view| request.web_view() == Some(view))
            && request.http_method().as_deref() == Some("GET")
        {
            request.uri().and_then(|uri| {
                let url = Url::parse(&uri).ok()?;
                previews.get(token(&url)?)
            })
        } else {
            None
        };
        let (status, body) = document.map_or_else(|| (404, NOT_FOUND.to_vec()), |body| (200, body));
        let length = body.len() as i64;
        let input = MemoryInputStream::from_bytes(&Bytes::from_owned(body));
        let response = URISchemeResponse::new(&input, length);
        response.set_status(status, None);
        response.set_content_type("text/html; charset=utf-8");
        let headers = MessageHeaders::new(MessageHeadersType::Response);
        headers.append("Content-Security-Policy", CSP);
        headers.append("X-Content-Type-Options", "nosniff");
        headers.append("Referrer-Policy", "no-referrer");
        headers.append("Cache-Control", "no-store");
        headers.append("Permissions-Policy", PERMISSIONS);
        response.set_http_headers(headers);
        request.finish_with_response(&response);
    });

    view.connect_decide_policy(|_, decision, kind| {
        if kind != PolicyDecisionType::Response {
            return false;
        }
        let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() else {
            return false;
        };
        if response.is_main_frame_main_resource()
            && response
                .request()
                .and_then(|request| request.uri())
                .is_some_and(|uri| uri.starts_with("hoh-preview:"))
        {
            decision.ignore();
            return true;
        }
        false
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn published_visual_is_immutable_and_scoped_to_its_conversation() {
        use sha2::{Digest, Sha256};
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("visuals");
        std::fs::create_dir(&dir).unwrap();
        let html = "<!doctype html><canvas></canvas>";
        let digest = Sha256::digest(format!("chat-1\0{html}"));
        let id = format!("html-{}", hoh_protocol::approval::hex(&digest[..16]));
        let path = dir.join(format!("{id}.html"));
        std::fs::write(&path, html).unwrap();
        let previews = HtmlPreviews::default();
        let issued = previews.visual(root.path(), "chat-1", &id).unwrap();
        let url = Url::parse(&issued).unwrap();
        assert_eq!(previews.get(token(&url).unwrap()).unwrap(), html.as_bytes());
        assert!(previews.visual(root.path(), "chat-2", &id).is_err());
        assert!(previews.visual(root.path(), "chat-1", "../report").is_err());
        std::fs::write(&path, "changed").unwrap();
        assert!(previews.visual(root.path(), "chat-1", &id).is_err());
        std::fs::remove_file(&path).unwrap();
        std::fs::write(dir.join("other"), html).unwrap();
        std::os::unix::fs::symlink(dir.join("other"), path).unwrap();
        assert!(previews.visual(root.path(), "chat-1", &id).is_err());
    }

    #[test]
    fn preview_tokens_only_resolve_to_bounded_cache_entries() {
        let previews = HtmlPreviews::default();
        let first = Url::parse(&previews.store("first".into()).unwrap()).unwrap();
        let first_token = token(&first).unwrap();
        assert_eq!(
            previews.get(first_token),
            Some(format!("first{LAYOUT}").into_bytes())
        );
        assert!(!navigation_allowed(
            &Url::parse(&format!("https://localhost/{first_token}")).unwrap()
        ));
        assert!(!navigation_allowed(
            &Url::parse(&format!("{first}?different")).unwrap()
        ));
        for index in 0..LIMIT {
            previews.store(index.to_string()).unwrap();
        }
        assert_eq!(previews.get(first_token), None);
    }

    #[cfg(feature = "electron")]
    #[test]
    fn electron_protocol_resolves_only_the_exact_issued_handle() {
        let previews = HtmlPreviews::default();
        let issued = previews.store("body".into()).unwrap();
        assert_eq!(previews.document(&issued), Some(format!("body{LAYOUT}")));
        for other in [
            issued.replace("hoh-preview:", "https:"),
            issued.replace("localhost/", "localhost/part/../"),
            issued.replace("localhost/", "user@localhost/"),
            format!("{issued}?other"),
            format!("{issued}#other"),
        ] {
            assert!(previews.document(&other).is_none());
        }
        assert!(HtmlPreviews::default().document(&issued).is_none());
    }

    #[test]
    fn same_body_previews_get_distinct_handles_and_evict_in_insertion_order() {
        let previews = HtmlPreviews::default();
        let store = |body: &str| Url::parse(&previews.store(body.into()).unwrap()).unwrap();
        let a = store("shared body");
        let b = store("shared body");
        let a = token(&a).unwrap();
        let b = token(&b).unwrap();
        assert_ne!(a, b);
        assert_eq!(
            previews.get(a),
            Some(format!("shared body{LAYOUT}").into_bytes())
        );
        assert_eq!(
            previews.get(b),
            Some(format!("shared body{LAYOUT}").into_bytes())
        );

        for _ in 2..LIMIT {
            store("later");
        }
        let newest = store("newest");
        assert_eq!(previews.get(a), None);
        assert_eq!(
            previews.get(b),
            Some(format!("shared body{LAYOUT}").into_bytes())
        );
        assert_eq!(
            previews.get(token(&newest).unwrap()),
            Some(format!("newest{LAYOUT}").into_bytes())
        );
    }

    #[test]
    fn expired_handles_resolve_to_no_document_and_are_removed_at_the_next_insert() {
        let previews = HtmlPreviews::default();
        let expired = Url::parse(&previews.store("old".into()).unwrap()).unwrap();
        let live = Url::parse(&previews.store("fresh".into()).unwrap()).unwrap();
        {
            let mut docs = previews.0.lock().unwrap();
            docs.front_mut().unwrap().inserted = Instant::now() - TTL;
        }
        assert_eq!(previews.get(token(&expired).unwrap()), None);
        assert_eq!(
            previews.get(token(&live).unwrap()),
            Some(format!("fresh{LAYOUT}").into_bytes())
        );
        let later = Url::parse(&previews.store("later".into()).unwrap()).unwrap();
        let docs = previews.0.lock().unwrap();
        let keys: Vec<_> = docs.iter().map(|doc| doc.token.as_str()).collect();
        assert_eq!(keys, [token(&live).unwrap(), token(&later).unwrap()]);
    }

    #[test]
    fn preview_actions_only_allow_the_exact_document_anchor_in_a_subframe() {
        let previews = HtmlPreviews::default();
        let doc = Url::parse(&previews.store("first".into()).unwrap()).unwrap();
        let sibling = Url::parse(&previews.store("second".into()).unwrap()).unwrap();
        let app = Url::parse("tauri://localhost/").unwrap();
        let external = Url::parse("https://example.test/").unwrap();
        let mut fragment = doc.clone();
        fragment.set_fragment(Some("details"));
        let mut query = doc.clone();
        query.set_query(Some("mode=draft"));
        for (source, destination, subframe, allowed) in [
            (&app, &doc, true, true),
            (&app, &doc, false, false),
            (&doc, &fragment, true, true),
            (&doc, &fragment, false, false),
            (&doc, &query, true, false),
            (&doc, &sibling, true, false),
            (&doc, &external, true, false),
        ] {
            assert_eq!(
                preview_action_allowed(Some(source), Some(destination), subframe),
                allowed,
                "{source} -> {destination}, subframe={subframe}"
            );
        }
    }

    #[test]
    fn separate_preview_caches_never_share_document_bytes() {
        let first = HtmlPreviews::default();
        let second = HtmlPreviews::default();
        let a = Url::parse(&first.store("first".into()).unwrap()).unwrap();
        let b = Url::parse(&second.store("second".into()).unwrap()).unwrap();
        let a = token(&a).unwrap();
        let b = token(&b).unwrap();
        assert_eq!(first.get(a), Some(format!("first{LAYOUT}").into_bytes()));
        assert_eq!(second.get(b), Some(format!("second{LAYOUT}").into_bytes()));
        assert_eq!(first.get(b), None);
        assert_eq!(second.get(a), None);
    }

    #[test]
    fn new_preview_handlers_resolve_shared_documents_without_refreshing_eviction_order() {
        let previews = HtmlPreviews::default();
        let store = |cache: &HtmlPreviews, text: &str| {
            Url::parse(&cache.store(text.into()).unwrap()).unwrap()
        };
        let oldest = store(&previews, "oldest");
        let retained = store(&previews, "retained");
        for _ in 2..LIMIT {
            store(&previews, "another document");
        }

        let replacement_handler = previews.clone();
        let oldest_token = token(&oldest).unwrap();
        let retained_token = token(&retained).unwrap();
        assert_eq!(
            replacement_handler.get(oldest_token),
            Some(format!("oldest{LAYOUT}").into_bytes())
        );
        let mut fragment = retained.clone();
        fragment.set_fragment(Some("details"));
        assert_eq!(token(&fragment), Some(retained_token));
        assert_eq!(
            replacement_handler.get(retained_token),
            Some(format!("retained{LAYOUT}").into_bytes())
        );

        let newest = store(&replacement_handler, "newest");
        for handler in [&previews, &replacement_handler] {
            assert_eq!(handler.get(oldest_token), None);
            assert_eq!(
                handler.get(retained_token),
                Some(format!("retained{LAYOUT}").into_bytes())
            );
            assert_eq!(
                handler.get(token(&newest).unwrap()),
                Some(format!("newest{LAYOUT}").into_bytes())
            );
        }
    }

    #[test]
    fn expired_html_preview_returns_unavailable_for_the_shell_to_reload() {
        let previews = HtmlPreviews::default();
        let url = Url::parse(&previews.store("synthetic html".into()).unwrap()).unwrap();
        let preview_token = token(&url).unwrap().to_owned();
        {
            let mut cache = previews.0.lock().unwrap();
            cache.front_mut().unwrap().inserted -= TTL + Duration::from_secs(1);
        }

        assert_eq!(previews.get(&preview_token), None);
        assert!(
            std::str::from_utf8(NOT_FOUND)
                .unwrap()
                .contains("Preview unavailable. Reload the preview.")
        );
        assert!(
            std::str::from_utf8(NOT_FOUND)
                .unwrap()
                .contains("hoh-preview-unavailable")
        );
    }

    #[test]
    fn previews_load_only_as_subframes_and_cannot_leave_their_document() {
        let app = Url::parse("tauri://localhost/").unwrap();
        let preview = Url::parse(&format!("{SCHEME}://localhost/{}", "0".repeat(48))).unwrap();
        let other = Url::parse(&format!("{SCHEME}://localhost/{}", "1".repeat(48))).unwrap();
        let mut fragment = preview.clone();
        fragment.set_fragment(Some("anchor"));
        assert!(preview_action_allowed(Some(&app), Some(&preview), true));
        assert!(!preview_action_allowed(Some(&app), Some(&preview), false));
        assert!(preview_action_allowed(
            Some(&preview),
            Some(&fragment),
            true
        ));
        assert!(!preview_action_allowed(Some(&preview), Some(&other), true));
        assert!(!preview_action_allowed(Some(&preview), Some(&app), true));
        assert!(preview_action_allowed(None, Some(&app), false));
    }
}
