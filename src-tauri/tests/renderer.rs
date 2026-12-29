//! Opens a page in the real browser engine of the operating system.
//!
//! Window systems insist on running in the main thread, which the usual test
//! harness reserves for itself. This file is therefore an ordinary program
//! (`harness = false`) that fails by a panic or an exit code.

use std::{
    io::{Read, Write},
    net::TcpListener,
    time::Duration,
};

use bytestream_core::mirror::PageRenderer;
use bytestream_lib::renderer::WebviewRenderer;

/// Creates its content with several techniques used by real websites.
const PAGE: &str = r##"<!DOCTYPE html><html lang="en"><head><title>Test</title>
<style id="css"></style></head>
<body onload="ready()"><noscript>Please enable JavaScript</noscript><div id="app"></div>
<canvas id="chart" width="4" height="4"></canvas><p id="late"></p><x-card></x-card>
<script>
  function ready() {}
  alert('Nobody can close this dialog');
  document.getElementById('css').sheet.insertRule('.inserted { color: red }');
  customElements.define('x-card', class extends HTMLElement {
    connectedCallback() {
      this.attachShadow({ mode: 'open' }).innerHTML = '<a href="/card">Card</a>';
    }
  });
  fetch('/data').then((answer) => answer.text()).then((text) => {
    requestAnimationFrame(() => {
      document.getElementById('app').innerHTML = `<a href="#/shop">${text}</a>`;
    });
  });
  new IntersectionObserver(([entry]) => {
    if (entry.isIntersecting) entry.target.innerHTML = '<b>Loaded when visible</b>';
  }).observe(document.getElementById('late'));
  const internals = window.__TAURI_INTERNALS__;
  Promise.resolve(internals?.invoke('sites_list')).then(
    (sites) => { if (sites) document.body.append('COMMAND ALLOWED'); }, () => {});
</script></body></html>"##;

/// Serves the page and, after a delay, the data it asks for.
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // Browsers open connections in advance that stay unused.
            std::thread::spawn(move || {
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..length]);
                let (kind, body) = if request.starts_with("GET /data ") {
                    std::thread::sleep(Duration::from_millis(700));
                    ("text/plain", "Text from the server")
                } else {
                    ("text/html", PAGE)
                };
                let length = body.len();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\n\
                     Connection: close\r\n\r\n{body}"
                );
            });
        }
    });
    address
}

fn check(html: &str) {
    for expected in [
        "<!DOCTYPE html>",
        "lang=\"en\"",
        "<a href=\"#/shop\">Text from the server</a>",
        "<b>Loaded when visible</b>",
        "<a href=\"/card\">Card</a>",
        "color: red",
        "data:image/png",
    ] {
        assert!(html.contains(expected), "{expected} is missing in:\n{html}");
    }
    for unexpected in ["<script", "<noscript", "onload", "<canvas", "COMMAND ALLOWED"] {
        assert!(!html.contains(unexpected), "{unexpected} was found in:\n{html}");
    }
}

fn main() {
    let has_display = ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|v| std::env::var_os(v).is_some());
    if cfg!(target_os = "linux") && !has_display {
        println!("skipped: this test needs a display, for example of xvfb-run");
        return;
    }
    // Without a main window the user interface does not have to be built.
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default()
        .invoke_handler(bytestream_lib::commands_for_main_window())
        .setup(|app| {
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let test = tauri::async_runtime::spawn({
                    let renderer = WebviewRenderer::new(handle.clone());
                    async move {
                        let url = serve().parse().unwrap();
                        let page = renderer.render(&url, "").await.unwrap();
                        assert_eq!(page.url, url);
                        check(&page.html);
                    }
                });
                let result = tokio::time::timeout(Duration::from_secs(90), test).await;
                let success = matches!(result, Ok(Ok(())));
                println!("page rendering: {}", if success { "ok" } else { "FAILED" });
                // Ends the program directly; closing the last window would do so
                // as well, but always report success.
                std::process::exit(i32::from(!success));
            });
            Ok(())
        })
        .build(context)
        .unwrap();
    app.run(|_, event| {
        // Destroying the window of the page must not end the test early.
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            api.prevent_exit();
        }
    });
}
