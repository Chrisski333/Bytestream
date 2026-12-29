//! Opens web pages in the browser engine of the operating system for website
//! copies, see `bytestream_core::mirror`.
//!
//! Every page gets an invisible window of its own that is destroyed afterwards.
//! The pages are untrusted. They are isolated as follows:
//!
//! * The label of the window is not part of any capability, so the plugins of
//!   Tauri reject all calls; `lib.rs` does the same for the program's commands.
//! * The windows run in private mode: they share no cookies with the program or
//!   with each other and leave nothing on the disk.
//! * They cannot open windows, start downloads or load anything but web pages.

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use bytestream_core::{
    Error, ErrorCode, Result,
    mirror::{PageRenderer, RenderedPage},
};
use futures_util::{FutureExt, future::BoxFuture};
use serde::{Deserialize, de::DeserializeOwned};
use tauri::{
    AppHandle, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    utils::config::BackgroundThrottlingPolicy,
    webview::{NewWindowResponse, PageLoadEvent},
};
use tokio::{
    sync::{Semaphore, watch},
    time::{Instant, sleep, timeout},
};

use crate::internal;

/// All labels of invisible windows start with this text.
pub const LABEL_PREFIX: &str = "render-";

/// Every window is a browser process that needs a lot of memory.
const MAX_WINDOWS: usize = 3;
/// Time for loading the page with everything it embeds.
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);
/// Time for the scripts afterwards. Pages that never come to rest, for example
/// because of a news ticker, are copied as they are at the end.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(12);
/// A page is finished if nothing has happened for this time. Engines run the
/// timers of invisible windows only once per second, hence not shorter.
const IDLE_MS: f64 = 1200.0;
const POLL_INTERVAL: Duration = Duration::from_millis(200);
/// Time for the answer to a single script.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(10);

/// Implements [`PageRenderer`] with invisible windows.
pub struct WebviewRenderer {
    app: AppHandle,
    windows: Semaphore,
    next_id: AtomicU64,
}

/// Destroys the window in any case, even if the copy is cancelled.
struct Window(WebviewWindow);

impl Drop for Window {
    fn drop(&mut self) {
        if let Err(error) = self.0.destroy() {
            log::warn!("cannot close an invisible window: {error}");
        }
    }
}

/// Result of `snapshot.js`.
#[derive(Deserialize)]
#[serde(untagged)]
enum Snapshot {
    Page { url: Url, html: String },
    Failed { error: String },
}

impl PageRenderer for WebviewRenderer {
    fn render<'a>(
        &'a self,
        url: &'a Url,
        user_agent: &'a str,
    ) -> BoxFuture<'a, Result<RenderedPage>> {
        self.open(url, user_agent).boxed()
    }
}

impl WebviewRenderer {
    pub fn new(app: AppHandle) -> Self {
        Self { app, windows: Semaphore::new(MAX_WINDOWS), next_id: AtomicU64::new(0) }
    }

    async fn open(&self, url: &Url, user_agent: &str) -> Result<RenderedPage> {
        let _permit = self.windows.acquire().await.map_err(internal)?;
        let (loaded, mut is_loaded) = watch::channel(false);
        let window = Window(self.create_window(url, user_agent, loaded)?);

        timeout(LOAD_TIMEOUT, is_loaded.wait_for(|loaded| *loaded))
            .await
            .map_err(|_| Error::new(ErrorCode::Timeout, "page load"))?
            .map_err(internal)?;
        let end = Instant::now() + SETTLE_TIMEOUT;
        while Instant::now() < end {
            // No answer means that the page is just being replaced by another one.
            let idle: Option<f64> = window.evaluate("window.__bytestreamIdle?.() ?? -1").await;
            if idle.is_some_and(|idle| idle >= IDLE_MS) {
                break;
            }
            sleep(POLL_INTERVAL).await;
        }

        let json: Option<String> = window.evaluate(include_str!("snapshot.js")).await;
        let json = json.ok_or_else(|| internal("no answer from the page"))?;
        match serde_json::from_str(&json).map_err(internal)? {
            Snapshot::Page { url, html } => Ok(RenderedPage { url, html }),
            Snapshot::Failed { error } => Err(internal(error)),
        }
    }

    fn create_window(
        &self,
        url: &Url,
        user_agent: &str,
        loaded: watch::Sender<bool>,
    ) -> Result<WebviewWindow> {
        let label = format!("{LABEL_PREFIX}{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let mut builder =
            WebviewWindowBuilder::new(&self.app, label, WebviewUrl::External(url.clone()))
                .title("AUTEVICO Bytestream")
                // Pages choose their layout by the size of the window.
                .inner_size(1280.0, 900.0)
                .visible(false)
                .focused(false)
                .skip_taskbar(true)
                .incognito(true)
                .devtools(false)
                .background_throttling(BackgroundThrottlingPolicy::Disabled)
                .initialization_script_for_all_frames(include_str!("prepare.js"))
                .on_navigation(is_allowed)
                .on_new_window(|_, _| NewWindowResponse::Deny)
                .on_download(|_, _| false)
                .on_page_load(move |_, payload| {
                    if payload.event() == PageLoadEvent::Finished {
                        loaded.send_replace(true);
                    }
                });
        if !user_agent.is_empty() {
            builder = builder.user_agent(user_agent);
        }
        builder.build().map_err(internal)
    }
}

impl Window {
    /// Runs a script and returns its value; `None` if there is no usable answer.
    async fn evaluate<T: DeserializeOwned>(&self, script: &str) -> Option<T> {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let callback = move |json| drop(sender.send(json));
        self.0.eval_with_callback(script, callback).ok()?;
        let json = timeout(SCRIPT_TIMEOUT, receiver.recv()).await.ok()??;
        serde_json::from_str(&json).ok()
    }
}

/// Whether a page may load an address, including those of its frames.
fn is_allowed(url: &Url) -> bool {
    match url.scheme() {
        // On Windows Tauri serves the user interface and its internal interface
        // under these names.
        "http" | "https" => !url.host_str().is_some_and(|host| {
            ["tauri.localhost", "ipc.localhost", "asset.localhost"].contains(&host)
        }),
        "about" | "blob" | "data" => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_cannot_reach_internal_addresses() {
        let allowed = |url: &str| is_allowed(&Url::parse(url).unwrap());
        assert!(allowed("https://example.org/") && allowed("about:blank"));
        for url in ["file:///etc/passwd", "tauri://localhost/", "http://tauri.localhost/"] {
            assert!(!allowed(url), "{url}");
        }
    }
}
