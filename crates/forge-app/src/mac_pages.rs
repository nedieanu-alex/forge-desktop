#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use forge_browser::BoxFuture;
use forge_browser::bridge::{
    Area, History, LOG_HANDLER, LOG_RECORD_MAX, LOG_SCRIPT, PAGE_SCRIPT, PageEvent, PageEvents,
    PageInfo, PageResult, Pages, RecordLimit, ShotFormat, World, url_allowed,
};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSImageCompressionFactor, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSActivityOptions, NSArray, NSData, NSDictionary, NSError, NSHTTPURLResponse,
    NSJSONSerialization, NSJSONWritingOptions, NSKeyValueChangeKey, NSKeyValueObservingOptions,
    NSNumber, NSObjectNSKeyValueObserverRegistration, NSProcessInfo, NSString, NSURL, NSURLRequest,
    ns_string,
};
use objc2_web_kit::{
    WKContentWorld, WKFrameInfo, WKMediaCaptureType, WKNavigation, WKNavigationAction,
    WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationResponse,
    WKNavigationResponsePolicy, WKOpenPanelParameters, WKPermissionDecision, WKScriptMessage,
    WKScriptMessageHandler, WKSecurityOrigin, WKSnapshotConfiguration, WKUIDelegate,
    WKUserContentController, WKUserScript, WKUserScriptInjectionTime, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore, WKWindowFeatures,
};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::webviews::{PagePlace, PhysicalBounds, page_place};

const FORGE_WORLD: &str = "forge";
const BROWSER_NAME: &str = "Version/18.0 Safari/605.1.15";
const LOAD_WAIT: Duration = Duration::from_secs(20);
const CANCELLED: isize = -999;
const POLICY_STOPPED: isize = 102;

type Done<T> = oneshot::Sender<Result<T, String>>;

struct Page {
    view: Retained<WKWebView>,
    delegate: Retained<PageDelegate>,
    profile: PathBuf,
    first_url: String,
    parked: bool,
    pane: Cell<Option<(f64, f64, f64, f64)>>,
    last_size: Cell<Option<(f64, f64)>>,
    device: Cell<Option<(u32, u32)>>,
}

type Activity = Retained<ProtocolObject<dyn NSObjectProtocol>>;

thread_local! {
    static PAGES: RefCell<BTreeMap<String, Page>> = const { RefCell::new(BTreeMap::new()) };
    static AWAKE: RefCell<Option<Activity>> = const { RefCell::new(None) };
}

fn keep_awake() {
    let wanted = PAGES.with_borrow(|pages| pages.values().any(|page| page.parked));
    AWAKE.with_borrow_mut(|held| {
        let info = NSProcessInfo::processInfo();
        if wanted && held.is_none() {
            *held = Some(info.beginActivityWithOptions_reason(
                NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
                ns_string!("An agent is using the browser"),
            ));
        } else if !wanted && let Some(activity) = held.take() {
            // SAFETY: the token came from `beginActivityWithOptions:reason:` and is ended once.
            unsafe { info.endActivity(&activity) };
        }
    });
}

fn view_of(page: &str) -> Result<Retained<WKWebView>, String> {
    PAGES
        .with_borrow(|pages| pages.get(page).map(|page| page.view.clone()))
        .ok_or_else(|| "the browser page is closed".to_owned())
}

fn on_main<T: Send + 'static>(
    work: impl FnOnce(MainThreadMarker, Done<T>) + Send + 'static,
) -> BoxFuture<'static, Result<T, String>> {
    let (tx, rx) = oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        autoreleasepool(|_| match MainThreadMarker::new() {
            Some(mtm) => work(mtm, tx),
            None => drop(tx),
        });
    });
    Box::pin(async move {
        rx.await
            .unwrap_or_else(|_| Err("the browser page closed before it answered".into()))
    })
}

fn address(url: Option<Retained<NSURL>>) -> Option<String> {
    url.and_then(|url| url.absoluteString())
        .map(|url| url.to_string())
}

fn url_of(view: &WKWebView) -> Option<String> {
    // SAFETY: plain property read on the main thread, where the view lives.
    address(unsafe { view.URL() })
}

fn title_of(view: &WKWebView) -> String {
    // SAFETY: plain property read on the main thread, where the view lives.
    unsafe { view.title() }
        .map(|title| title.to_string())
        .unwrap_or_default()
}

fn load_error(error: &NSError) -> String {
    if error.code() == POLICY_STOPPED {
        "the address is a download or a file Forge's browser does not open".to_owned()
    } else {
        error.localizedDescription().to_string()
    }
}

struct Waiting {
    navigation: Retained<WKNavigation>,
    done: Done<()>,
}

struct DelegateState {
    page: String,
    profile: PathBuf,
    events: PageEvents,
    waiting: RefCell<Option<Waiting>>,
    records: RefCell<RecordLimit>,
}

define_class!(
    // SAFETY: NSObject has no subclassing rules, and the class has no Drop implementation.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ForgePageDelegate"]
    #[ivars = DelegateState]
    struct PageDelegate;

    // SAFETY: NSObjectProtocol has no rules of its own.
    unsafe impl NSObjectProtocol for PageDelegate {}

    // SAFETY: every signature below matches WKNavigationDelegate.
    unsafe impl WKNavigationDelegate for PageDelegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn may_open(
            &self,
            _view: &WKWebView,
            action: &WKNavigationAction,
            decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: property reads on the live action WebKit passed in.
            let (url, top, download) = unsafe {
                (
                    address(action.request().URL()),
                    action.targetFrame().is_some_and(|frame| frame.isMainFrame()),
                    action.respondsToSelector(sel!(shouldPerformDownload))
                        && action.shouldPerformDownload(),
                )
            };
            let allowed = !download
                && url.is_some_and(|url| {
                    url_allowed(&url)
                        || url.starts_with("blob:")
                        || url == "about:srcdoc"
                        || (!top && url.starts_with("data:"))
                });
            decide.call((if allowed {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            },));
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn may_show(
            &self,
            _view: &WKWebView,
            response: &WKNavigationResponse,
            decide: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            // SAFETY: property reads on the live response WebKit passed in.
            let (reply, top, readable) = unsafe {
                (
                    response.response(),
                    response.isForMainFrame(),
                    response.canShowMIMEType(),
                )
            };
            let mut attachment = false;
            if let Some(http) = reply.downcast_ref::<NSHTTPURLResponse>() {
                attachment = header(http, "Content-Disposition")
                    .is_some_and(|value| value.trim_start().to_ascii_lowercase().starts_with("attachment"));
                if top {
                    self.emit(PageEvent::Status {
                        url: address(reply.URL()).unwrap_or_default(),
                        status: u16::try_from(http.statusCode()).unwrap_or(0),
                    });
                }
            }
            decide.call((if readable && !attachment {
                WKNavigationResponsePolicy::Allow
            } else {
                WKNavigationResponsePolicy::Cancel
            },));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn started(&self, view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.emit(PageEvent::Started {
                url: url_of(view).unwrap_or_default(),
            });
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn committed(&self, view: &WKWebView, navigation: Option<&WKNavigation>) {
            self.emit(PageEvent::Committed {
                url: url_of(view).unwrap_or_default(),
            });
            self.settle(navigation, Ok(()));
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, view: &WKWebView, navigation: Option<&WKNavigation>) {
            self.settle(navigation, Ok(()));
            self.emit(PageEvent::Loaded);
            self.info(view);
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn not_opened(&self, view: &WKWebView, navigation: Option<&WKNavigation>, error: &NSError) {
            self.failed(view, navigation, error);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn broke_off(&self, view: &WKWebView, navigation: Option<&WKNavigation>, error: &NSError) {
            self.failed(view, navigation, error);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn crashed(&self, _view: &WKWebView) {
            self.emit(PageEvent::Crashed);
            if let Some(waiting) = self.ivars().waiting.take() {
                let _ = waiting.done.send(Err("the page stopped working".into()));
            }
        }
    }

    // SAFETY: every signature below matches WKUIDelegate.
    unsafe impl WKUIDelegate for PageDelegate {
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn popup(
            &self,
            _view: &WKWebView,
            _configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            // SAFETY: property reads on the live action WebKit passed in.
            if let Some(url) = address(unsafe { action.request().URL() }) {
                self.emit(PageEvent::Popup { url });
            }
            None
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            _view: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn()>,
        ) {
            self.dialog(message);
            done.call(());
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            _view: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(Bool)>,
        ) {
            self.dialog(message);
            done.call((Bool::NO,));
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            _view: &WKWebView,
            message: &NSString,
            _default: Option<&NSString>,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(*mut NSString)>,
        ) {
            self.dialog(message);
            done.call((null_mut(),));
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn choose_file(
            &self,
            _view: &WKWebView,
            _parameters: &WKOpenPanelParameters,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            self.emit(PageEvent::FileChooser);
            done.call((null_mut(),));
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn camera(
            &self,
            _view: &WKWebView,
            _origin: &WKSecurityOrigin,
            _frame: &WKFrameInfo,
            _kind: WKMediaCaptureType,
            decide: &DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            decide.call((WKPermissionDecision::Deny,));
        }
    }

    // SAFETY: the signature below matches WKScriptMessageHandler.
    unsafe impl WKScriptMessageHandler for PageDelegate {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn heard(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: property reads on the live message WebKit passed in.
            let (body, top) = unsafe { (message.body(), message.frameInfo().isMainFrame()) };
            if let Some(record) = body.downcast_ref::<NSString>()
                && top
                && record.length() <= LOG_RECORD_MAX
                && self.ivars().records.borrow_mut().admit(Instant::now())
            {
                self.emit(PageEvent::Log {
                    record: record.to_string(),
                });
            }
        }
    }

    impl PageDelegate {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn changed(
            &self,
            _key: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _context: *mut std::ffi::c_void,
        ) {
            if let Some(view) = object.and_then(|object| object.downcast_ref::<WKWebView>()) {
                self.info(view);
            }
        }
    }
);

fn header(http: &NSHTTPURLResponse, name: &str) -> Option<String> {
    http.valueForHTTPHeaderField(&NSString::from_str(name))
        .map(|value| value.to_string())
}

impl PageDelegate {
    fn new(mtm: MainThreadMarker, state: DelegateState) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(state);
        // SAFETY: `init` is NSObject's plain initializer.
        unsafe { msg_send![super(this), init] }
    }

    fn emit(&self, event: PageEvent) {
        let state = self.ivars();
        state.events.send(&state.profile, &state.page, event);
    }

    fn info(&self, view: &WKWebView) {
        self.emit(PageEvent::Info {
            url: url_of(view).unwrap_or_default(),
            title: title_of(view),
        });
    }

    fn dialog(&self, message: &NSString) {
        self.emit(PageEvent::Dialog {
            message: message.to_string().chars().take(500).collect(),
        });
    }

    fn settle(&self, navigation: Option<&WKNavigation>, outcome: Result<(), String>) {
        let ours = self
            .ivars()
            .waiting
            .borrow()
            .as_ref()
            .is_some_and(|waiting| {
                navigation.is_some_and(|navigation| {
                    std::ptr::eq(navigation, Retained::as_ptr(&waiting.navigation))
                })
            });
        if ours && let Some(waiting) = self.ivars().waiting.take() {
            let _ = waiting.done.send(outcome);
        }
    }

    fn failed(&self, view: &WKWebView, navigation: Option<&WKNavigation>, error: &NSError) {
        if error.code() == CANCELLED {
            self.settle(
                navigation,
                Err("the page was replaced before it opened".into()),
            );
            return;
        }
        let error = load_error(error);
        self.settle(navigation, Err(error.clone()));
        self.emit(PageEvent::Failed { error });
        self.info(view);
    }
}

pub fn agent_store(mtm: MainThreadMarker) -> Retained<WKWebsiteDataStore> {
    // SAFETY: plain class method, main thread proven by the marker.
    unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) }
}

pub struct NewPage {
    pub id: String,
    pub profile: PathBuf,
    pub url: String,
    pub parked: bool,
}

pub struct Prepared {
    pub configuration: Retained<WKWebViewConfiguration>,
    delegate: Retained<PageDelegate>,
}

pub fn prepare(
    mtm: MainThreadMarker,
    page: &NewPage,
    store: Option<&WKWebsiteDataStore>,
    events: &PageEvents,
) -> Prepared {
    let delegate = PageDelegate::new(
        mtm,
        DelegateState {
            page: page.id.clone(),
            profile: page.profile.clone(),
            events: events.clone(),
            waiting: RefCell::new(None),
            records: RefCell::default(),
        },
    );
    // SAFETY: a fresh configuration, set up on the main thread before any view uses it.
    let configuration = unsafe {
        let configuration = WKWebViewConfiguration::new(mtm);
        if let Some(store) = store {
            configuration.setWebsiteDataStore(store);
        }
        configuration.setApplicationNameForUserAgent(Some(&NSString::from_str(BROWSER_NAME)));
        configuration
            .preferences()
            .setJavaScriptCanOpenWindowsAutomatically(false);
        let scripts = configuration.userContentController();
        let world = WKContentWorld::worldWithName(&NSString::from_str(FORGE_WORLD), mtm);
        let own = WKContentWorld::pageWorld(mtm);
        for (source, world) in [(PAGE_SCRIPT, &world), (LOG_SCRIPT, &own)] {
            scripts.addUserScript(
                &WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                    WKUserScript::alloc(mtm),
                    &NSString::from_str(source),
                    WKUserScriptInjectionTime::AtDocumentStart,
                    true,
                    world,
                ),
            );
        }
        scripts.addScriptMessageHandler_contentWorld_name(
            ProtocolObject::from_ref(&*delegate),
            &own,
            &NSString::from_str(LOG_HANDLER),
        );
        configuration
    };
    Prepared {
        configuration,
        delegate,
    }
}

pub struct OpenPage {
    id: String,
}

pub fn open(
    page: NewPage,
    prepared: Prepared,
    view: Retained<WKWebView>,
) -> Result<OpenPage, String> {
    let delegate = prepared.delegate;
    // SAFETY: the delegate outlives the view's use of it (both live in `PAGES`), and the observers
    // added here are removed in `OpenPage::drop` before either goes away.
    unsafe {
        view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        for key in [ns_string!("title"), ns_string!("URL")] {
            view.addObserver_forKeyPath_options_context(
                &delegate,
                key,
                NSKeyValueObservingOptions::New,
                null_mut(),
            );
        }
        let covered = sel!(_setWindowOcclusionDetectionEnabled:);
        if page.parked && view.respondsToSelector(covered) {
            let _: () = msg_send![&*view, _setWindowOcclusionDetectionEnabled: false];
        }
    }
    let url = page.url.clone();
    let id = page.id.clone();
    PAGES.with_borrow_mut(|pages| {
        pages.insert(
            page.id,
            Page {
                view: view.clone(),
                delegate,
                profile: page.profile,
                first_url: page.url,
                parked: page.parked,
                pane: Cell::new(None),
                last_size: Cell::new(None),
                device: Cell::new(None),
            },
        );
    });
    let opened = OpenPage { id };
    keep_awake();
    place(&opened.id);
    load(&view, &url)?;
    Ok(opened)
}

fn load(view: &WKWebView, url: &str) -> Result<Retained<WKNavigation>, String> {
    let url = NSURL::URLWithString(&NSString::from_str(url))
        .ok_or_else(|| "that address is not valid".to_owned())?;
    // SAFETY: a plain load on the main thread.
    unsafe { view.loadRequest(&NSURLRequest::requestWithURL(&url)) }
        .ok_or_else(|| "the page could not be opened".to_owned())
}

impl OpenPage {
    pub fn set_pane(&self, pane: Option<PhysicalBounds>) {
        PAGES.with_borrow(|pages| {
            let Some(page) = pages.get(&self.id) else {
                return;
            };
            let scale = page
                .view
                .window()
                .map_or(1.0, |window| window.backingScaleFactor())
                .max(0.5);
            page.pane.set(pane.map(|pane| {
                (
                    f64::from(pane.x) / scale,
                    f64::from(pane.y) / scale,
                    f64::from(pane.width) / scale,
                    f64::from(pane.height) / scale,
                )
            }));
        });
        place(&self.id);
    }
}

impl Drop for OpenPage {
    fn drop(&mut self) {
        let Some(page) = PAGES.with_borrow_mut(|pages| pages.remove(&self.id)) else {
            return;
        };
        keep_awake();
        if let Some(waiting) = page.delegate.ivars().waiting.take() {
            let _ = waiting.done.send(Err("the browser page is closed".into()));
        }
        // SAFETY: undoes exactly what `prepare` and `open` set up, once.
        unsafe {
            for key in [ns_string!("title"), ns_string!("URL")] {
                page.view.removeObserver_forKeyPath(&page.delegate, key);
            }
            page.view.setNavigationDelegate(None);
            page.view.setUIDelegate(None);
            page.view.stopLoading();
            if let Some(mtm) = MainThreadMarker::new() {
                page.view
                    .configuration()
                    .userContentController()
                    .removeScriptMessageHandlerForName_contentWorld(
                        &NSString::from_str(LOG_HANDLER),
                        &WKContentWorld::pageWorld(mtm),
                    );
            }
        }
        page.delegate.emit(PageEvent::Closed);
    }
}

fn place(id: &str) {
    let Some((view, wanted, hidden)) = PAGES.with_borrow(|pages| {
        let page = pages.get(id)?;
        let wanted = page_place(page.pane.get(), page.last_size.get(), page.device.get());
        if page.pane.get().is_some() {
            page.last_size
                .set(page.pane.get().map(|(_, _, width, height)| (width, height)));
        }
        Some((
            page.view.clone(),
            wanted,
            page.pane.get().is_none() && !page.parked,
        ))
    }) else {
        return;
    };
    let PagePlace {
        x,
        y,
        width,
        height,
        zoom,
    } = wanted;
    // SAFETY: geometry changes on the main thread, where both views live.
    unsafe {
        let Some(parent) = view.superview() else {
            return;
        };
        let top = if parent.isFlipped() {
            y
        } else {
            NSView::frame(&parent).size.height - y - height
        };
        view.setFrame(CGRect::new(
            CGPoint::new(x, top),
            CGSize::new(width, height),
        ));
        if (view.pageZoom() - zoom).abs() > 0.001 {
            view.setPageZoom(zoom);
        }
        view.setHidden(hidden);
    }
}

fn json_value(value: &AnyObject) -> Result<Value, String> {
    if let Some(text) = value.downcast_ref::<NSString>() {
        return Ok(Value::String(text.to_string()));
    }
    let row = NSArray::from_slice(&[value]);
    // SAFETY: `row` is checked to be valid JSON before it is written.
    unsafe {
        if !NSJSONSerialization::isValidJSONObject(&row) {
            return Err("the script's answer is not plain data".into());
        }
        let data =
            NSJSONSerialization::dataWithJSONObject_options_error(&row, NSJSONWritingOptions(0))
                .map_err(|error| error.localizedDescription().to_string())?;
        serde_json::from_slice::<Vec<Value>>(&data.to_vec())
            .ok()
            .and_then(|mut row| row.pop())
            .ok_or_else(|| "the script's answer could not be read".to_owned())
    }
}

fn script_error(error: &NSError) -> String {
    error
        .userInfo()
        .objectForKey(ns_string!("WKJavaScriptExceptionMessage"))
        .and_then(|text| text.downcast_ref::<NSString>().map(ToString::to_string))
        .unwrap_or_else(|| error.localizedDescription().to_string())
}

fn encode(tiff: &[u8], format: ShotFormat) -> Result<Vec<u8>, String> {
    autoreleasepool(|_| {
        let picture = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(tiff))
            .ok_or("the screenshot could not be read")?;
        // SAFETY: the compression factor is an NSNumber, as AppKit asks.
        let data = unsafe {
            match format {
                ShotFormat::Png => picture.representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &NSDictionary::new(),
                ),
                ShotFormat::Jpeg { quality } => {
                    let factor = NSNumber::new_f64(f64::from(quality) / 100.0);
                    picture.representationUsingType_properties(
                        NSBitmapImageFileType::JPEG,
                        &NSDictionary::from_slices::<NSString>(
                            &[NSImageCompressionFactor],
                            &[&*factor as &AnyObject],
                        ),
                    )
                }
            }
        };
        data.map(|data| data.to_vec())
            .ok_or_else(|| "the screenshot could not be saved".to_owned())
    })
}

fn shoot(mtm: MainThreadMarker, page: &str, area: Option<Area>, done: Done<Vec<u8>>) {
    let view = match view_of(page) {
        Ok(view) => view,
        Err(error) => {
            let _ = done.send(Err(error));
            return;
        }
    };
    let done = Cell::new(Some(done));
    let taken = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
        let Some(done) = done.take() else {
            return;
        };
        // SAFETY: WebKit passes either null or an object valid for this call.
        let result = unsafe {
            match (image.as_ref(), error.as_ref()) {
                (Some(image), _) => image
                    .TIFFRepresentation()
                    .map(|data| data.to_vec())
                    .ok_or_else(|| "the screenshot was empty".to_owned()),
                (None, Some(error)) => Err(error.localizedDescription().to_string()),
                (None, None) => Err("the screenshot was empty".to_owned()),
            }
        };
        let _ = done.send(result);
    });
    // SAFETY: a fresh configuration used for one call on the main thread.
    unsafe {
        let shot = WKSnapshotConfiguration::new(mtm);
        shot.setAfterScreenUpdates(false);
        let zoom = view.pageZoom().max(0.1);
        let width = match area {
            Some(area) => {
                shot.setRect(CGRect::new(
                    CGPoint::new(area.x * zoom, area.y * zoom),
                    CGSize::new(area.width * zoom, area.height * zoom),
                ));
                area.width
            }
            None => NSView::frame(&view).size.width / zoom,
        };
        let scale = view
            .window()
            .map_or(1.0, |window| window.backingScaleFactor())
            .max(1.0);
        shot.setSnapshotWidth(Some(&NSNumber::new_f64(width / scale)));
        view.takeSnapshotWithConfiguration_completionHandler(Some(&shot), &taken);
    }
}

pub struct MacPages;

impl Pages for MacPages {
    fn list(&self, profile: &Path) -> BoxFuture<'_, Vec<PageInfo>> {
        let profile = profile.to_path_buf();
        let listed = on_main(move |_, done| {
            let pages = PAGES.with_borrow(|pages| {
                pages
                    .iter()
                    .filter(|(_, page)| page.profile == profile)
                    .map(|(id, page)| PageInfo {
                        id: id.clone(),
                        url: url_of(&page.view).unwrap_or_else(|| page.first_url.clone()),
                        title: title_of(&page.view),
                    })
                    .collect::<Vec<_>>()
            });
            let _ = done.send(Ok(pages));
        });
        Box::pin(async move { listed.await.unwrap_or_default() })
    }

    fn navigate(&self, page: &str, url: &str) -> PageResult<'_, ()> {
        let (page, url) = (page.to_owned(), url.to_owned());
        let opened = on_main(move |_, done| {
            let view = match view_of(&page) {
                Ok(view) => view,
                Err(error) => {
                    let _ = done.send(Err(error));
                    return;
                }
            };
            let bare = |url: &str| url.split('#').next().unwrap_or("").to_owned();
            let in_page =
                url.contains('#') && url_of(&view).is_some_and(|now| bare(&now) == bare(&url));
            let navigation = match load(&view, &url) {
                Ok(navigation) => navigation,
                Err(error) => {
                    let _ = done.send(Err(error));
                    return;
                }
            };
            if in_page {
                let _ = done.send(Ok(()));
                return;
            }
            let delegate =
                PAGES.with_borrow(|pages| pages.get(&page).map(|page| page.delegate.clone()));
            let Some(delegate) = delegate else {
                return;
            };
            let old = delegate
                .ivars()
                .waiting
                .replace(Some(Waiting { navigation, done }));
            if let Some(old) = old {
                let _ = old
                    .done
                    .send(Err("another address was opened instead".into()));
            }
        });
        Box::pin(async move {
            tokio::time::timeout(LOAD_WAIT, opened)
                .await
                .unwrap_or_else(|_| {
                    Err("the page has not answered after 20 s; it may still be loading, so wait for its text or open it again".into())
                })
        })
    }

    fn reload(&self, page: &str) -> PageResult<'_, ()> {
        let page = page.to_owned();
        on_main(move |_, done| {
            let result = view_of(&page).map(|view| {
                // SAFETY: a plain reload on the main thread.
                unsafe { view.reload() };
            });
            let _ = done.send(result);
        })
    }

    fn history(&self, page: &str) -> PageResult<'_, History> {
        let page = page.to_owned();
        on_main(move |_, done| {
            let result = view_of(&page).map(|view| {
                // SAFETY: property reads on the main thread.
                unsafe {
                    let list = view.backForwardList();
                    let back = list.backList().to_vec();
                    let current = back.len();
                    let entries = back
                        .into_iter()
                        .chain(list.currentItem())
                        .chain(list.forwardList().to_vec())
                        .map(|item| {
                            (
                                address(Some(item.URL())).unwrap_or_default(),
                                item.title()
                                    .map(|title| title.to_string())
                                    .unwrap_or_default(),
                            )
                        })
                        .collect();
                    History { current, entries }
                }
            });
            let _ = done.send(result);
        })
    }

    fn go(&self, page: &str, entry: usize) -> PageResult<'_, ()> {
        let page = page.to_owned();
        on_main(move |_, done| {
            let result = view_of(&page).and_then(|view| {
                // SAFETY: the item comes from this view's own list, on the main thread.
                unsafe {
                    let list = view.backForwardList();
                    let step = isize::try_from(entry)
                        .ok()
                        .and_then(|entry| {
                            entry.checked_sub(isize::try_from(list.backList().count()).ok()?)
                        })
                        .ok_or("that history entry does not exist")?;
                    let item = list
                        .itemAtIndex(step)
                        .ok_or("that history entry does not exist")?;
                    view.goToBackForwardListItem(&item);
                    Ok(())
                }
            });
            let _ = done.send(result);
        })
    }

    fn evaluate(&self, page: &str, world: World, script: &str) -> PageResult<'_, Value> {
        let (page, script) = (page.to_owned(), script.to_owned());
        on_main(move |mtm, done| {
            let view = match view_of(&page) {
                Ok(view) => view,
                Err(error) => {
                    let _ = done.send(Err(error));
                    return;
                }
            };
            let done = Cell::new(Some(done));
            let answered = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
                let Some(done) = done.take() else {
                    return;
                };
                // SAFETY: WebKit passes either null or an object valid for this call.
                let result = unsafe {
                    match (value.as_ref(), error.as_ref()) {
                        (_, Some(error)) => Err(script_error(error)),
                        (Some(value), None) => json_value(value),
                        (None, None) => Ok(Value::Null),
                    }
                };
                let _ = done.send(result);
            });
            // SAFETY: the block matches the signature WebKit asks for, on the main thread.
            unsafe {
                let world = match world {
                    World::Page => WKContentWorld::pageWorld(mtm),
                    World::Forge => {
                        WKContentWorld::worldWithName(&NSString::from_str(FORGE_WORLD), mtm)
                    }
                };
                view.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(&script),
                    None,
                    &world,
                    Some(&answered),
                );
            }
        })
    }

    fn screenshot(
        &self,
        page: &str,
        area: Option<Area>,
        format: ShotFormat,
    ) -> PageResult<'_, Vec<u8>> {
        let page = page.to_owned();
        let shot = on_main(move |mtm, done| shoot(mtm, &page, area, done));
        Box::pin(async move {
            let tiff = shot.await?;
            tokio::task::spawn_blocking(move || encode(&tiff, format))
                .await
                .map_err(|err| format!("save the screenshot: {err}"))?
        })
    }

    fn set_device(
        &self,
        page: &str,
        size: Option<(u32, u32)>,
        user_agent: Option<&str>,
    ) -> PageResult<'_, ()> {
        let (page, user_agent) = (page.to_owned(), user_agent.map(str::to_owned));
        on_main(move |_, done| {
            let result = view_of(&page).map(|view| {
                PAGES.with_borrow(|pages| {
                    if let Some(page) = pages.get(&page) {
                        page.device.set(size);
                    }
                });
                // SAFETY: a plain property change on the main thread.
                unsafe {
                    view.setCustomUserAgent(
                        user_agent.as_deref().map(NSString::from_str).as_deref(),
                    );
                }
                place(&page);
            });
            let _ = done.send(result);
        })
    }
}

pub fn main_thread() -> Result<MainThreadMarker, String> {
    MainThreadMarker::new().ok_or_else(|| "browser pages open on the main thread only".to_owned())
}
