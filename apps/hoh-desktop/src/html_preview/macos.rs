//! Register preview documents with WebKit and admit them only as subframes.
use super::{CSP, HtmlPreviews, NOT_FOUND, PERMISSIONS, SCHEME, preview_action_allowed, token};
use block2::Block;
use objc2::{
    AllocAnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class,
    msg_send,
    rc::{Retained, Weak},
    runtime::{NSObject, NSObjectProtocol, ProtocolObject, Sel},
};
use objc2_foundation::{NSData, NSDictionary, NSError, NSHTTPURLResponse, NSString};
use objc2_web_kit::{
    WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationResponse,
    WKNavigationResponsePolicy, WKURLSchemeHandler, WKURLSchemeTask, WKWebView,
    WKWebViewConfiguration,
};
use std::cell::RefCell;
use tauri::{Manager, Url};

// WKWebView's navigationDelegate is weak. Atelier has one main view on the main thread;
// the proxy in turn holds Wry's delegate weakly, so it cannot keep the view alive.
thread_local! {
    static NAVIGATION: RefCell<Option<Retained<PreviewNavigation>>> = const { RefCell::new(None) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HtmlPreviews]
    struct PreviewScheme;

    unsafe impl NSObjectProtocol for PreviewScheme {}

    unsafe impl WKURLSchemeHandler for PreviewScheme {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start(&self, view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            // The handler is synchronous on WebKit's main thread. Complete it before
            // yielding, so no callback can run after WebKit stops the task.
            unsafe {
                if !self.respond(view, task) {
                    let error = NSError::errorWithDomain_code_userInfo(
                        &NSString::from_str("local.hoh.desktop.preview"),
                        1,
                        None,
                    );
                    task.didFailWithError(&error);
                }
            }
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop(&self, _: &WKWebView, _: &ProtocolObject<dyn WKURLSchemeTask>) {}
    }
);

impl PreviewScheme {
    fn respond(&self, view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) -> bool {
        // SAFETY: live WebKit objects on the main thread. The active policy must
        // be our proxy before serving any authored bytes.
        let guarded = unsafe { view.navigationDelegate() }
            .is_some_and(|delegate| delegate.isKindOfClass(PreviewNavigation::class()));
        if !guarded {
            return false;
        }
        let request = unsafe { task.request() };
        let Some(url) = request.URL() else {
            return false;
        };
        let html = request
            .HTTPMethod()
            .filter(|method| method.to_string() == "GET")
            .and_then(|_| url.absoluteString())
            .and_then(|url| Url::parse(&url.to_string()).ok())
            .and_then(|url| self.ivars().get(token(&url)?));
        let (status, body) = html.as_deref().map_or((404, NOT_FOUND), |body| (200, body));
        let keys = [
            "Content-Type",
            "Content-Security-Policy",
            "X-Content-Type-Options",
            "Referrer-Policy",
            "Cache-Control",
            "Permissions-Policy",
        ]
        .map(NSString::from_str);
        let values = [
            "text/html; charset=utf-8",
            CSP,
            "nosniff",
            "no-referrer",
            "no-store",
            PERMISSIONS,
        ]
        .map(NSString::from_str);
        let headers = NSDictionary::from_slices(
            &keys.each_ref().map(|s| &**s),
            &values.each_ref().map(|s| &**s),
        );
        let Some(response) = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
            NSHTTPURLResponse::alloc(),
            &url,
            status,
            Some(&NSString::from_str("HTTP/1.1")),
            Some(&headers),
        ) else {
            return false;
        };
        // SAFETY: WebKit invoked the start callback, and the response precedes data and completion.
        unsafe {
            task.didReceiveResponse(&response);
            task.didReceiveData(&NSData::with_bytes(body));
            task.didFinish();
        }
        true
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Weak<ProtocolObject<dyn WKNavigationDelegate>>]
    struct PreviewNavigation;

    unsafe impl NSObjectProtocol for PreviewNavigation {}

    impl PreviewNavigation {
        // Let WebKit discover and call every optional Wry navigation method
        // beyond the two policy decisions intercepted below.
        #[unsafe(method(respondsToSelector:))]
        fn responds(&self, selector: Sel) -> bool {
            let own: bool = unsafe { msg_send![super(self), respondsToSelector: selector] };
            own || self.ivars().load().is_some_and(|delegate| delegate.respondsToSelector(selector))
        }

        #[unsafe(method_id(forwardingTargetForSelector:))]
        fn forwarding_target(&self, selector: Sel) -> Option<Retained<ProtocolObject<dyn WKNavigationDelegate>>> {
            self.ivars().load().filter(|delegate| delegate.respondsToSelector(selector))
        }
    }

    unsafe impl WKNavigationDelegate for PreviewNavigation {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_action(
            &self,
            view: &WKWebView,
            action: &WKNavigationAction,
            decision: &Block<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: these are the live action objects and decision block for this callback.
            unsafe {
                let destination = action.request().URL().and_then(|url| url.absoluteString())
                    .and_then(|url| Url::parse(&url.to_string()).ok());
                let source = action.sourceFrame().and_then(|frame| frame.request().URL())
                    .and_then(|url| url.absoluteString())
                    .and_then(|url| Url::parse(&url.to_string()).ok());
                let is_subframe = action.targetFrame().is_some_and(|frame| !frame.isMainFrame());
                if !preview_action_allowed(source.as_ref(), destination.as_ref(), is_subframe) {
                    decision.call((WKNavigationActionPolicy::Cancel,));
                } else if let Some(delegate) = self.ivars().load() {
                    delegate.webView_decidePolicyForNavigationAction_decisionHandler(view, action, decision);
                } else {
                    decision.call((WKNavigationActionPolicy::Cancel,));
                }
            }
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(
            &self,
            view: &WKWebView,
            response: &WKNavigationResponse,
            decision: &Block<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            // SAFETY: these are the live response objects and decision block for this callback.
            unsafe {
                let is_preview = response.response().URL()
                    .and_then(|url| url.scheme())
                    .is_some_and(|scheme| scheme.to_string() == SCHEME);
                if is_preview && response.isForMainFrame() {
                    decision.call((WKNavigationResponsePolicy::Cancel,));
                } else if let Some(delegate) = self.ivars().load() {
                    delegate.webView_decidePolicyForNavigationResponse_decisionHandler(view, response, decision);
                } else {
                    decision.call((WKNavigationResponsePolicy::Cancel,));
                }
            }
        }
    }
);

pub fn create_main_window(app: &tauri::App) -> tauri::Result<()> {
    let main_thread = MainThreadMarker::new().expect("Tauri setup runs on the main thread");
    // SAFETY: this configuration is made on the main thread before creating the webview.
    let config = unsafe { WKWebViewConfiguration::new(main_thread) };
    let handler = main_thread
        .alloc::<PreviewScheme>()
        .set_ivars(app.state::<HtmlPreviews>().inner().clone());
    // SAFETY: PreviewScheme is a conforming NSObject initialized on the main thread.
    let handler: Retained<PreviewScheme> = unsafe { msg_send![super(handler), init] };
    // Register directly with WebKit. A scheme registered through Tauri's builder
    // would be considered a local origin by its IPC capability resolver.
    unsafe {
        config.setURLSchemeHandler_forURLScheme(
            Some(ProtocolObject::from_ref(&*handler)),
            &NSString::from_str(SCHEME),
        );
    }
    let window = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .expect("the main window has a build-time configuration");
    tauri::WebviewWindowBuilder::from_config(app, window)?
        .with_webview_configuration(config)
        .build()?
        .with_webview(|platform| {
            // SAFETY: on macOS Tauri supplies a live WKWebView on its main thread.
            let view = unsafe { &*platform.inner().cast::<WKWebView>() };
            let main_thread = view.mtm();
            if let Some(original) = unsafe { view.navigationDelegate() } {
                let proxy = main_thread
                    .alloc::<PreviewNavigation>()
                    .set_ivars(Weak::new(&original));
                let proxy: Retained<PreviewNavigation> = unsafe { msg_send![super(proxy), init] };
                unsafe { view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*proxy))) };
                NAVIGATION.with(|navigation| *navigation.borrow_mut() = Some(proxy));
            }
        })?;
    Ok(())
}
