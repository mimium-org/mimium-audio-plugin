use clack_extensions::gui::{GuiSize, Window};
use clack_plugin::prelude::PluginError;
use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};
use serde_json::Value;
use std::cell::OnceCell;
use std::process::Command;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use url::Url;
use wry::{NewWindowResponse, WebView, WebViewBuilder};

const MAX_IPC_BODY_BYTES: usize = 1024 * 1024;

#[cfg(not(debug_assertions))]
const DISABLE_CONTEXT_MENU_SCRIPT: &str = r#"
window.addEventListener(
    'contextmenu',
    (event) => {
        event.preventDefault();
    },
    { capture: true }
);
"#;


/// WebView2 loads at most 2 MB from a string, and the page is larger. On Windows it comes from this address, which
/// wry answers itself for the protocol `mimium`.
#[cfg(not(debug_assertions))]
const WINDOWS_PAGE_ORIGIN: &str = "http://mimium.localhost";

pub struct EmbeddedWebviewConfig {
    pub width: u32,
    pub height: u32,
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    pub debug_url: &'static str,
    #[cfg_attr(debug_assertions, allow(dead_code))]
    pub release_html: &'static str,
}

pub struct EmbeddedWebviewGui {
    webview: Rc<WebView>,
    #[cfg(target_os = "macos")]
    _command_keys: crate::command_keys::CommandKeys,
}

#[derive(Clone, Debug, Default)]
struct NavigationPolicy {
    internal_origin: Option<UrlOrigin>,
}

#[derive(Clone, Debug)]
struct UrlOrigin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl NavigationPolicy {
    fn from_config(config: &EmbeddedWebviewConfig) -> Self {
        #[cfg(debug_assertions)]
        {
            Self {
                internal_origin: UrlOrigin::parse(config.debug_url),
            }
        }

        #[cfg(not(debug_assertions))]
        {
            let _ = config;
            Self {
                internal_origin: if cfg!(windows) { UrlOrigin::parse(WINDOWS_PAGE_ORIGIN) } else { None },
            }
        }
    }

    fn should_allow_embedded_navigation(&self, url: &Url) -> bool {
        self.internal_origin
            .as_ref()
            .is_some_and(|origin| origin.matches(url))
    }
}

impl UrlOrigin {
    fn parse(url: &str) -> Option<Self> {
        let parsed = Url::parse(url).ok()?;
        Some(Self {
            scheme: parsed.scheme().to_string(),
            host: parsed.host_str()?.to_string(),
            port: parsed.port_or_known_default(),
        })
    }

    fn matches(&self, url: &Url) -> bool {
        url.scheme() == self.scheme
            && url
                .host_str()
                .is_some_and(|host| host.eq_ignore_ascii_case(&self.host))
            && url.port_or_known_default() == self.port
    }
}

impl EmbeddedWebviewGui {
    /// The messages that `ipc_handler` puts into `replies` go to the page at once. Hosts may not call the plugin back
    /// while it is inactive, and the editor would stay empty.
    pub fn new<F>(
        parent: Window<'_>,
        config: &EmbeddedWebviewConfig,
        size: GuiSize,
        replies: Arc<Mutex<Vec<String>>>,
        ipc_handler: F,
    ) -> Result<Self, PluginError>
    where
        F: Fn(Value) + 'static,
    {
        let parent_handle = PluginParentWindow::from_clap_window(&parent)
            .ok_or(PluginError::Message("Unsupported window type"))?;
        let navigation_policy = NavigationPolicy::from_config(config);

        // The handler exists before the webview does.
        let own_webview: Rc<OnceCell<Weak<WebView>>> = Rc::default();
        let reply_webview = Rc::clone(&own_webview);

        // Without a folder of its own, WebView2 writes next to the program of the host, where it has no permission.
        #[cfg(windows)]
        let mut web_context = wry::WebContext::new(Some(webview_data_dir()));
        // wry gives up on the whole webview when the window cannot take the focus. A click gives it the focus later.
        #[cfg(windows)]
        let builder = WebViewBuilder::new_with_web_context(&mut web_context).with_focused(false);
        #[cfg(not(windows))]
        let builder = WebViewBuilder::new();

        let mut builder = builder
            .with_ipc_handler(move |request| {
                let body = request.body();
                if body.len() > MAX_IPC_BODY_BYTES {
                    eprintln!(
                        "[mimium] dropped oversized IPC body: {} bytes (limit {})",
                        body.len(),
                        MAX_IPC_BODY_BYTES
                    );
                    return;
                }
                if let Ok(message) = serde_json::from_str::<Value>(body) {
                    ipc_handler(message);
                    if let Some(webview) = reply_webview.get().and_then(Weak::upgrade) {
                        let messages = replies.lock().map(|mut queue| std::mem::take(&mut *queue));
                        for message in messages.unwrap_or_default() {
                            send_message(&webview, &message);
                        }
                    }
                }
            })
            .with_navigation_handler({
                let navigation_policy = navigation_policy.clone();
                move |url| handle_navigation_request(&url, &navigation_policy)
            })
            .with_new_window_req_handler(|url, _features| handle_new_window_request(&url))
            .with_bounds(bounds(size));

        #[cfg(debug_assertions)]
        {
            builder = builder.with_url(config.debug_url);
        }
        #[cfg(not(debug_assertions))]
        {
            builder = builder.with_initialization_script(DISABLE_CONTEXT_MENU_SCRIPT);
            #[cfg(windows)]
            {
                let html = config.release_html;
                builder = builder
                    .with_custom_protocol("mimium".to_string(), move |_id, _request| {
                        wry::http::Response::builder()
                            .header("Content-Type", "text/html; charset=utf-8")
                            .body(std::borrow::Cow::Borrowed(html.as_bytes()))
                            .unwrap_or_default()
                    })
                    .with_url("mimium://localhost/");
            }
            #[cfg(not(windows))]
            {
                builder = builder.with_html(config.release_html);
            }
        }

        let webview = builder
            .with_accept_first_mouse(true)
            .build_as_child(&parent_handle)
            .map_err(|error| {
                eprintln!("[mimium] failed to create the webview: {error}");
                #[cfg(windows)]
                show_error_text(&parent_handle, size, &error.to_string());
                PluginError::Message("Failed to create webview")
            })?;

        #[cfg(target_os = "macos")]
        keep_at_top(&webview);
        #[cfg(target_os = "macos")]
        let _command_keys = {
            use wry::WebViewExtMacOS;
            crate::command_keys::CommandKeys::new(&webview.webview())
        };

        let webview = Rc::new(webview);
        let _ = own_webview.set(Rc::downgrade(&webview));
        Ok(Self {
            webview,
            #[cfg(target_os = "macos")]
            _command_keys,
        })
    }

    pub fn resize(&self, size: GuiSize) {
        let _ = self.webview.set_bounds(bounds(size));
    }

    pub fn send_message(&self, json: &str) {
        send_message(&self.webview, json);
    }
}

/// wry lets the space below the webview grow with the parent, but in a parent whose y axis points down that is the space
/// above. The editor would move down when the host makes the parent larger after it opened the window.
#[cfg(target_os = "macos")]
fn keep_at_top(webview: &WebView) {
    use objc2_app_kit::NSAutoresizingMaskOptions;
    use wry::WebViewExtMacOS;

    let view = webview.webview();
    // SAFETY: hosts open the window on the main thread, and the parent has the view.
    if unsafe { view.superview() }.is_some_and(|parent| parent.isFlipped()) {
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMaxYMargin);
    }
}

/// Sizes in CLAP are physical pixels on Windows and logical ones on macOS.
fn bounds(size: GuiSize) -> wry::Rect {
    #[cfg(windows)]
    let size = wry::dpi::PhysicalSize::new(size.width, size.height).into();
    #[cfg(not(windows))]
    let size = wry::dpi::LogicalSize::new(size.width as f64, size.height as f64).into();
    wry::Rect {
        position: wry::dpi::LogicalPosition::new(0.0, 0.0).into(),
        size,
    }
}

#[cfg(windows)]
fn webview_data_dir() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("mimium-audio-plugin")
        .join("WebView2")
}

/// Says in the plugin window why the editor is missing. The window of the host removes it when it closes.
#[cfg(windows)]
fn show_error_text(parent: &PluginParentWindow, size: GuiSize, error: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_CHILD, WS_VISIBLE};

    let RawWindowHandle::Win32(handle) = parent.0 else {
        return;
    };
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let class = wide("STATIC");
    let text = wide(&format!(
        "The mimium editor could not open.\r\n\r\n{error}\r\n\r\nIt needs the Microsoft Edge WebView2 Runtime."
    ));
    // SAFETY: both strings end with 0 and outlive the call, and the host keeps the parent window alive during it.
    unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            text.as_ptr(),
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            size.width as i32,
            size.height as i32,
            handle.hwnd.get() as _,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
    }
}

fn send_message(webview: &WebView, json: &str) {
    let Ok(payload_literal) = serde_json::to_string(json) else {
        eprintln!("[mimium] failed to encode ui message payload");
        return;
    };

    let js = format!(
        "(() => {{ const handler = window.__onPluginMessage; if (!handler) return; try {{ handler(JSON.parse({payload_literal})); }} catch (error) {{ console.error('mimium ui message parse failed', error); }} }})();"
    );

    if let Err(error) = webview.evaluate_script(&js) {
        eprintln!("[mimium] webview evaluate_script failed: {error}");
    }
}

fn handle_navigation_request(url: &str, navigation_policy: &NavigationPolicy) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return true;
    };

    if !matches!(parsed.scheme(), "http" | "https") {
        return true;
    }

    if navigation_policy.should_allow_embedded_navigation(&parsed) {
        return true;
    }

    open_external_url(parsed.as_str());
    false
}

fn handle_new_window_request(url: &str) -> NewWindowResponse {
    if let Ok(parsed) = Url::parse(url) {
        if matches!(parsed.scheme(), "http" | "https") {
            open_external_url(parsed.as_str());
        }
    }

    NewWindowResponse::Deny
}

fn open_external_url(url: &str) {
    if let Err(error) = spawn_external_browser(url) {
        eprintln!("failed to open external url {url}: {error}");
    }
}

fn spawn_external_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/open").arg(url).spawn().map(|_| ())
    }

    #[cfg(target_os = "windows")]
    {
        Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .map(|_| ())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(url).spawn().map(|_| ())
    }
}

struct PluginParentWindow(RawWindowHandle);

impl HasWindowHandle for PluginParentWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        Ok(unsafe { WindowHandle::borrow_raw(self.0) })
    }
}

impl PluginParentWindow {
    fn from_clap_window(window: &Window<'_>) -> Option<Self> {
        #[cfg(target_os = "macos")]
        {
            use raw_window_handle::AppKitWindowHandle;
            use std::ptr::NonNull;

            let parent_view = NonNull::new(window.as_cocoa_nsview()? as *mut std::ffi::c_void)?;
            let handle = AppKitWindowHandle::new(parent_view);
            Some(Self(RawWindowHandle::AppKit(handle)))
        }

        #[cfg(target_os = "windows")]
        {
            use raw_window_handle::Win32WindowHandle;
            use std::num::NonZeroIsize;

            let hwnd = window.as_win32_hwnd()?;
            let handle = Win32WindowHandle::new(NonZeroIsize::new(hwnd as isize)?);
            Some(Self(RawWindowHandle::Win32(handle)))
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            use raw_window_handle::XlibWindowHandle;

            let x11 = window.as_x11_handle()?;
            Some(Self(RawWindowHandle::Xlib(XlibWindowHandle::new(x11))))
        }
    }
}

/// Opens the real page in a window. It needs a release build, since debug builds load the page from the dev server.
#[cfg(all(test, windows, not(debug_assertions)))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WS_DISABLED,
        WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    #[test]
    fn the_page_loads_and_sends_messages() {
        open_the_page(WS_VISIBLE);
    }

    /// Such a window cannot take the focus, which must not stop the editor from opening.
    #[test]
    fn the_page_loads_in_a_disabled_window() {
        open_the_page(WS_DISABLED);
    }

    fn open_the_page(style: u32) {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: the class name ends with 0, and all other pointers may be null.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                WS_OVERLAPPEDWINDOW | style,
                0,
                0,
                1200,
                800,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null());

        let config = EmbeddedWebviewConfig {
            width: 1180,
            height: 760,
            debug_url: "",
            release_html: include_str!("../../webview/dist/index.html"),
        };
        let size = GuiSize { width: config.width, height: config.height };
        let received = Rc::new(std::cell::RefCell::new(Vec::new()));
        let messages = Rc::clone(&received);
        let gui = EmbeddedWebviewGui::new(Window::from_win32_hwnd(hwnd as _), &config, size, Arc::default(), move |m| {
            messages.borrow_mut().push(m["type"].as_str().unwrap_or_default().to_string());
        });
        assert!(gui.is_ok(), "the webview was not created");

        let end = Instant::now() + Duration::from_secs(60);
        while received.borrow().is_empty() && Instant::now() < end {
            let mut message = MSG::default();
            // SAFETY: `message` is valid for the calls, which run on the thread of the window.
            unsafe {
                while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(received.borrow().iter().any(|kind| kind == "request_state"), "got {:?}", received.borrow());
        assert!(webview_data_dir().is_dir());
    }
}
