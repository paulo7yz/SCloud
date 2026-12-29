//! SoundCloud sign-in through an embedded native browser window
//! (Edge WebView2 on Windows, WebKitGTK 4.1 on Linux).
//!
//! The window runs as a SEPARATE process (`scloud --sc-login`) so its event loop
//! doesn't interfere with the main window. The user signs in as usual (email, Google, Apple…),
//! the process sees the `oauth_token` cookie, prints it to stdout and exits.

use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const LOGIN_ARG: &str = "--sc-login";
/// Hidden background browser for write requests (likes, history).
pub const BRIDGE_ARG: &str = "--sc-bridge";

/// Profile folder of the embedded browser (sign-in cookies).
pub fn webview_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("SCloud")
        .join("webview")
}

/// Called from the main app: opens the sign-in window and waits for the token.
pub fn login_blocking() -> Result<String, String> {
    if !cfg!(any(windows, target_os = "linux")) {
        return Err("Janela de login nativa disponível apenas no Windows e Linux".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let out = Command::new(exe)
        .arg(LOGIN_ARG)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find_map(|l| l.strip_prefix("TOKEN:"))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "Janela de login fechada sem concluir o login".to_string())
}

/// Delete the saved sign-in in the embedded browser (for "Sign out").
pub fn forget_webview_session() {
    let _ = std::fs::remove_dir_all(webview_data_dir());
}

/// Entry point of the `--sc-login` process.
#[cfg(any(windows, target_os = "linux"))]
pub fn run_login_window() {
    use std::io::Write;
    use std::time::{Duration, Instant};
    use tao::{
        event::{Event, WindowEvent},
        event_loop::{ControlFlow, EventLoop},
        window::WindowBuilder,
    };
    use wry::{WebContext, WebViewBuilder};

    fn finish(token: &str) -> ! {
        let mut out = std::io::stdout();
        let _ = writeln!(out, "TOKEN:{token}");
        let _ = out.flush();
        std::process::exit(0);
    }

    let event_loop = EventLoop::new();
    let window = match WindowBuilder::new()
        .with_title("Entrar no SoundCloud — SCloud")
        .with_inner_size(tao::dpi::LogicalSize::new(480.0, 720.0))
        .build(&event_loop)
    {
        Ok(w) => w,
        Err(e) => {
            eprintln!("Erro ao criar janela de login: {e}");
            std::process::exit(1);
        }
    };

    let mut context = WebContext::new(Some(webview_data_dir()));
    // fallback: if the cookie is readable from JS, the page sends the token itself
    let script = r#"
        (function () {
          function check() {
            if (!location.hostname.endsWith('soundcloud.com')) return;
            var m = document.cookie.match(/(?:^|;\s*)oauth_token=([^;]+)/);
            if (m && window.ipc) window.ipc.postMessage(m[1]);
          }
          setInterval(check, 1000);
        })();
    "#;
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_url("https://soundcloud.com/signin")
        .with_initialization_script(script)
        .with_ipc_handler(|req| finish(req.body()))
        // Google/Apple/Facebook sign-in opens in a popup, so allow it
        .with_new_window_req_handler(|_url, _features| wry::NewWindowResponse::Allow);
    #[cfg(target_os = "linux")]
    let built = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().expect("GTK default_vbox indisponível");
        builder.build_gtk(vbox)
    };
    #[cfg(not(target_os = "linux"))]
    let built = builder.build(&window);
    let webview = match built
    {
        Ok(w) => w,
        Err(e) => {
            eprintln!("Erro ao criar WebView de login: {e}");
            std::process::exit(2);
        }
    };

    let mut last_check = Instant::now();
    event_loop.run(move |event, _, control_flow| {
        let _keep_window_alive = &window;
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(800));
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            std::process::exit(1);
        }
        // main path: read the browser cookie directly (works for HttpOnly too)
        if last_check.elapsed() >= Duration::from_millis(700) {
            last_check = Instant::now();
            if let Ok(cookies) = webview.cookies_for_url("https://soundcloud.com") {
                if let Some(c) = cookies
                    .iter()
                    .find(|c| c.name() == "oauth_token" && !c.value().is_empty())
                {
                    finish(c.value());
                }
            }
        }
    });
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn run_login_window() {
    std::process::exit(1);
}

// =====================================================================
// Bridge through a hidden browser.
//
// SoundCloud protects write requests (likes, history entries) with
// DataDome: a plain HTTP request from the app gets a 403. So such
// requests are sent with fetch straight from the soundcloud.com page in a hidden
// WebView with the same profile you signed in with; to SoundCloud it's just the website.
//
// Protocol: the main process writes JSON lines to the bridge's stdin
//   {"id":1,"method":"PUT","url":"…","token":"…","body":null}
// the bridge answers on stdout: {"id":1,"status":200}
// =====================================================================

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

pub struct Bridge {
    /// false once the bridge process has exited (it closes itself when idle)
    alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stdin: Mutex<std::process::ChildStdin>,
    pending: std::sync::Arc<Mutex<HashMap<u64, mpsc::Sender<Result<u16, String>>>>>,
    next: AtomicU64,
}

/// The current bridge; restarted if it closed due to idleness.
static BRIDGE: Mutex<Option<std::sync::Arc<Bridge>>> = Mutex::new(None);

/// How long the bridge lives without requests before closing (seconds).
const BRIDGE_IDLE_SECS: u64 = 45;

fn start_bridge() -> Result<Bridge, String> {
    if !cfg!(any(windows, target_os = "linux")) {
        return Err("ponte de navegador disponível apenas no Windows e Linux".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let stderr_stdio = dirs::data_local_dir()
        .map(|d| d.join("SCloud"))
        .and_then(|dir| {
            let _ = std::fs::create_dir_all(&dir);
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("bridge-error.log"))
                .ok()
        })
        .map(Stdio::from)
        .unwrap_or_else(Stdio::null);
    let mut child = Command::new(exe)
        .arg(BRIDGE_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr_stdio)
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdin = child.stdin.take().ok_or("sem stdin na ponte do navegador")?;
    let stdout = child.stdout.take().ok_or("sem stdout na ponte do navegador")?;
    let pending: std::sync::Arc<Mutex<HashMap<u64, mpsc::Sender<Result<u16, String>>>>> =
        Default::default();
    let p2 = pending.clone();
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let alive2 = alive.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            let Some(id) = v["id"].as_u64() else { continue };
            let res = match v["error"].as_str() {
                Some(e) => Err(e.to_string()),
                None => Ok(v["status"].as_u64().unwrap_or(0) as u16),
            };
            if let Some(tx) = p2.lock().unwrap().remove(&id) {
                let _ = tx.send(res);
            }
        }
        // the bridge closed: wake everyone who is waiting
        alive2.store(false, Ordering::Relaxed);
        for (_, tx) in p2.lock().unwrap().drain() {
            let _ = tx.send(Err("o navegador em segundo plano fechou".into()));
        }
    });
    // Reap the bridge process when it exits to avoid [scloud] <defunct> zombies
    let alive_reap = alive.clone();
    std::thread::spawn(move || {
        let _ = child.wait();
        alive_reap.store(false, Ordering::Relaxed);
    });
    Ok(Bridge {
        alive,
        stdin: Mutex::new(stdin),
        pending,
        next: AtomicU64::new(1),
    })
}

fn bridge() -> Result<std::sync::Arc<Bridge>, String> {
    let mut slot = BRIDGE.lock().unwrap();
    if let Some(b) = slot.as_ref() {
        if b.alive.load(Ordering::Relaxed) {
            return Ok(b.clone());
        }
    }
    let b = std::sync::Arc::new(start_bridge()?);
    *slot = Some(b.clone());
    Ok(b)
}

/// Run a request from the soundcloud.com page. Returns the HTTP status.
pub fn browser_fetch(
    method: &str,
    url: &str,
    token: &str,
    body: Option<serde_json::Value>,
) -> Result<u16, String> {
    // if the bridge closed from idleness right at the moment of the request, start a new one and retry
    let res = match browser_fetch_once(method, url, token, body.clone()) {
        Err(e) if e.contains("fechou") || e.contains("não responde") => {
            browser_fetch_once(method, url, token, body)
        }
        r => r,
    };
    if let Err(e) = &res {
        log_bridge_error(&format!("{method} {url}: {e}"));
    }
    res
}

fn browser_fetch_once(
    method: &str,
    url: &str,
    token: &str,
    body: Option<serde_json::Value>,
) -> Result<u16, String> {
    let bridge = bridge()?;
    let id = bridge.next.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel();
    bridge.pending.lock().unwrap().insert(id, tx);
    let line =
        serde_json::json!({ "id": id, "method": method, "url": url, "token": token, "body": body });
    {
        let mut stdin = bridge.stdin.lock().unwrap();
        writeln!(stdin, "{line}").map_err(|e| format!("o navegador em segundo plano não responde: {e}"))?;
        let _ = stdin.flush();
    }
    rx.recv_timeout(Duration::from_secs(120)).unwrap_or_else(|_| {
        bridge.pending.lock().unwrap().remove(&id);
        Err("o navegador em segundo plano não respondeu em 120 s".into())
    })
}

/// Entry point of the `--sc-bridge` process.
#[cfg(any(windows, target_os = "linux"))]
pub fn run_bridge() {
    use std::collections::{HashSet, VecDeque};
    use tao::{
        event::{Event, WindowEvent},
        event_loop::{ControlFlow, EventLoopBuilder},
        window::WindowBuilder,
    };
    use wry::{WebContext, WebViewBuilder};

    let event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // stdin → loop events; end of stdin = the main window closed → exit
    let p_in = proxy.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            match line {
                Ok(l) if !l.trim().is_empty() => {
                    let _ = p_in.send_event(l);
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        std::process::exit(0);
    });

    let window = match WindowBuilder::new()
        .with_title("SCloud — Verificação SoundCloud")
        .with_inner_size(tao::dpi::LogicalSize::new(480.0, 560.0))
        .with_visible(false)
        .build(&event_loop)
    {
        Ok(w) => w,
        Err(_) => std::process::exit(1),
    };
    let mut context = WebContext::new(Some(webview_data_dir()));
    let ready_script = r#"
        (function () {
          if (window.top === window && location.hostname === 'soundcloud.com') {
            var sent = false;
            function ready() { if (!sent && window.ipc) { sent = true; window.ipc.postMessage('__ready__'); } }
            if (document.readyState === 'complete') ready(); else window.addEventListener('load', ready);
            setTimeout(ready, 8000);
            return;
          }
          if (location.hostname.endsWith('captcha-delivery.com')) {
            function sendCookie(c, src) {
              if (typeof c !== 'string' || !c.includes('datadome=')) return;
              if (window.ipc) window.ipc.postMessage(JSON.stringify({ __dd_cookie__: c, __dd_src__: src }));
            }
            window.addEventListener('message', function (ev) {
              try {
                var d = typeof ev.data === 'string' ? JSON.parse(ev.data) : ev.data;
                if (d && d.cookie) sendCookie(d.cookie, 'postMessage');
              } catch (_) {}
            });
            var origFetch = window.fetch;
            if (origFetch) {
              window.fetch = async function () {
                var res = await origFetch.apply(this, arguments);
                try {
                  var u = String((arguments[0] && arguments[0].url) || arguments[0] || '');
                  if (u.includes('/captcha/check')) {
                    res.clone().json().then(function (j) {
                      if (j && j.cookie) sendCookie(j.cookie, 'fetch');
                    }).catch(function () {});
                  }
                } catch (_) {}
                return res;
              };
            }
            var origOpen = XMLHttpRequest.prototype.open;
            XMLHttpRequest.prototype.open = function (m, u) {
              this.__ddUrl = String(u || '');
              return origOpen.apply(this, arguments);
            };
            var origSend = XMLHttpRequest.prototype.send;
            XMLHttpRequest.prototype.send = function () {
              if (this.__ddUrl && this.__ddUrl.includes('/captcha/check')) {
                this.addEventListener('load', function () {
                  try {
                    var j = JSON.parse(this.responseText || '');
                    if (j && j.cookie) sendCookie(j.cookie, 'xhr');
                  } catch (_) {}
                });
              }
              return origSend.apply(this, arguments);
            };
          }
        })();
    "#;
    let p_ipc = proxy.clone();
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_url("https://soundcloud.com/discover")
        .with_initialization_script(ready_script)
        .with_ipc_handler(move |req| {
            let body = req.body();
            if body == "__ready__" {
                let _ = p_ipc.send_event("__ready__".to_string());
            } else {
                let _ = p_ipc.send_event(format!("__ipc__:{body}"));
            }
        });
    #[cfg(target_os = "linux")]
    let built = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().expect("GTK default_vbox indisponível");
        builder.build_gtk(vbox)
    };
    #[cfg(not(target_os = "linux"))]
    let built = builder.build(&window);
    let webview = match built {
        Ok(w) => w,
        Err(_) => std::process::exit(2),
    };

    fn dd_cookie_path() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("SCloud")
            .join("datadome.cookie")
    }

    fn save_dd_cookie(raw_cookie: &str) {
        let path = dd_cookie_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, raw_cookie);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }

    fn load_dd_cookie() -> Option<String> {
        let s = std::fs::read_to_string(dd_cookie_path()).ok()?;
        let s = s.trim().to_string();
        if s.contains("datadome=") {
            Some(s)
        } else {
            None
        }
    }

    fn apply_dd_cookie(wv: &wry::WebView, raw_cookie: &str, val: &str) -> bool {
        // Delete existing datadome cookies first so WebKitGTK doesn't send a stale duplicate
        for target_url in ["https://soundcloud.com", "https://api-v2.soundcloud.com"] {
            if let Ok(cookies) = wv.cookies_for_url(target_url) {
                for c in cookies {
                    if c.name() == "datadome" {
                        let _ = wv.delete_cookie(&c);
                    }
                }
            }
        }
        let cookie_obj = match wry::cookie::Cookie::parse(raw_cookie.to_string()) {
            Ok(mut c) => {
                if c.domain().is_none() {
                    c.set_domain(".soundcloud.com");
                }
                if c.path().is_none() {
                    c.set_path("/");
                }
                c
            }
            Err(_) => wry::cookie::Cookie::build(("datadome", val.to_string()))
                .domain(".soundcloud.com")
                .path("/")
                .secure(true)
                .same_site(wry::cookie::SameSite::Lax)
                .build(),
        };
        match wv.set_cookie(&cookie_obj) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("[bridge] falha em set_cookie: {e}");
                false
            }
        }
    }

    fn extract_dd_value(cookie_str: &str) -> Option<String> {
        let rest = cookie_str.split("datadome=").nth(1)?;
        let val = rest.split(';').next()?.trim();
        if val.is_empty() {
            None
        } else {
            Some(val.to_string())
        }
    }

    fn emit_stdout(val: &serde_json::Value) {
        let mut out = std::io::stdout();
        let _ = writeln!(out, "{val}");
        let _ = out.flush();
    }

    fn script(cmd: &str, datadome: Option<&str>) -> Option<String> {
        let v: serde_json::Value = serde_json::from_str(cmd).ok()?;
        let id = v["id"].as_u64()?;
        let method = serde_json::to_string(v["method"].as_str()?).ok()?;
        let url = serde_json::to_string(v["url"].as_str()?).ok()?;
        let auth =
            serde_json::to_string(&format!("OAuth {}", v["token"].as_str().unwrap_or(""))).ok()?;
        let dd = serde_json::to_string(datadome.unwrap_or("")).ok()?;
        let body = if v["body"].is_null() {
            "undefined".to_string()
        } else {
            serde_json::to_string(&v["body"].to_string()).ok()?
        };
        Some(format!(
            r#"(async () => {{
                try {{
                  const reqBody = {body};
                  const headers = {{
                    'Authorization': {auth},
                    'Accept': 'application/json, text/javascript, */*; q=0.1'
                  }};
                  let dd = {dd};
                  if (!dd) {{
                    const m = document.cookie.match(/(?:^|;\s*)datadome=([^;]+)/);
                    if (m) dd = decodeURIComponent(m[1]);
                  }}
                  if (dd) {{
                    headers['x-datadome-clientid'] = dd;
                  }}
                  if (reqBody !== undefined) {{
                    headers['Content-Type'] = 'application/json';
                  }}
                  const r = await fetch({url}, {{
                    method: {method},
                    credentials: 'include',
                    headers,
                    body: reqBody
                  }});
                  let captcha_url = null;
                  if (r.status === 403) {{
                    try {{
                      const txt = await r.text();
                      const j = JSON.parse(txt);
                      if (j && typeof j.url === 'string' && j.url.includes('captcha-delivery.com')) {{
                        captcha_url = j.url;
                      }}
                    }} catch (_) {{}}
                  }}
                  window.ipc.postMessage(JSON.stringify({{ id: {id}, status: r.status, captcha_url, dd_len: dd ? dd.length : 0 }}));
                }} catch (e) {{
                  window.ipc.postMessage(JSON.stringify({{ id: {id}, error: String(e) }}));
                }}
              }})();"#
        ))
    }

    let get_datadome = |wv: &wry::WebView| -> Option<String> {
        wv.cookies_for_url("https://soundcloud.com")
            .ok()?
            .into_iter()
            .find(|c| c.name() == "datadome" && !c.value().is_empty())
            .map(|c| c.value().to_string())
    };

    struct ActiveCaptcha {
        cmd: String,
        id: u64,
        started_at: std::time::Instant,
    }

    let mut ready = false;
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut in_flight: HashMap<u64, String> = HashMap::new();
    let mut retried_ids: HashSet<u64> = HashSet::new();
    let mut active_captcha: Option<ActiveCaptcha> = None;
    let mut pending_dd_cookie: Option<String> = None;
    let mut override_dd: Option<String> = None;
    if let Some(saved_raw) = load_dd_cookie() {
        if let Some(val) = extract_dd_value(&saved_raw) {
            let ok = apply_dd_cookie(&webview, &saved_raw, &val);
            eprintln!("[bridge] datadome restaurado do disco (dd_len={}, set_cookie={ok})", val.len());
            override_dd = Some(val);
        }
    }
    let mut last_activity = std::time::Instant::now();
    let idle = Duration::from_secs(BRIDGE_IDLE_SECS);
    let captcha_timeout = Duration::from_secs(110);

    event_loop.run(move |event, _, control_flow| {
        let _keep_window_alive = &window;
        if let Some(cap) = active_captcha.as_ref() {
            if cap.started_at.elapsed() >= captcha_timeout {
                let cap = active_captcha.take().unwrap();
                eprintln!("[bridge] tempo esgotado aguardando captcha");
                emit_stdout(&serde_json::json!({ "id": cap.id, "status": 403 }));
                window.set_visible(false);
                ready = false;
                let _ = webview.load_url("https://soundcloud.com/discover");
                last_activity = std::time::Instant::now();
                *control_flow = ControlFlow::WaitUntil(last_activity + idle);
                return;
            }
            *control_flow = ControlFlow::WaitUntil(std::time::Instant::now() + Duration::from_millis(500));
        } else {
            // close if there were no requests for a while: don't keep a browser in memory
            if last_activity.elapsed() >= idle && queue.is_empty() && in_flight.is_empty() {
                std::process::exit(0);
            }
            *control_flow = ControlFlow::WaitUntil(last_activity + idle);
        }

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                window.set_visible(false);
                if let Some(cap) = active_captcha.take() {
                    eprintln!("[bridge] janela de captcha fechada sem concluir verificacao");
                    emit_stdout(&serde_json::json!({ "id": cap.id, "status": 403 }));
                    ready = false;
                    let _ = webview.load_url("https://soundcloud.com/discover");
                    last_activity = std::time::Instant::now();
                }
            }
            Event::UserEvent(cmd) => {
                last_activity = std::time::Instant::now();
                if cmd == "__ready__" {
                    ready = true;
                    // Verify WebKitGTK cookie jar matches the refreshed datadome cookie before sending retries
                    if let Some(raw_cookie) = pending_dd_cookie.take() {
                        if let Some(val) = extract_dd_value(&raw_cookie) {
                            let jar_matches = get_datadome(&webview).as_deref() == Some(val.as_str());
                            if !jar_matches {
                                let ok = apply_dd_cookie(&webview, &raw_cookie, &val);
                                eprintln!("[bridge] reaplicando datadome no cookie jar (set_cookie={ok})");
                            }
                            let after_matches = get_datadome(&webview).as_deref() == Some(val.as_str());
                            eprintln!("[bridge] ready com datadome (cookie_match={after_matches}, dd_len={})", val.len());
                        }
                    }
                    let dd = override_dd.clone().or_else(|| get_datadome(&webview));
                    while let Some(c) = queue.pop_front() {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&c) {
                            if let Some(id) = v["id"].as_u64() {
                                in_flight.insert(id, c.clone());
                            }
                        }
                        if let Some(js) = script(&c, dd.as_deref()) {
                            let _ = webview.evaluate_script(&js);
                        }
                    }
                } else if let Some(ipc_body) = cmd.strip_prefix("__ipc__:") {
                    let Ok(v) = serde_json::from_str::<serde_json::Value>(ipc_body) else {
                        return;
                    };
                    // 1) Captcha delivered refreshed datadome cookie via postMessage or /captcha/check JSON
                    if let Some(cookie_str) = v["__dd_cookie__"].as_str() {
                        let src = v["__dd_src__"].as_str().unwrap_or("unknown");
                        if let Some(val) = extract_dd_value(cookie_str) {
                            if let Some(cap) = active_captcha.take() {
                                let set_ok = apply_dd_cookie(&webview, cookie_str, &val);
                                save_dd_cookie(cookie_str);
                                eprintln!("[bridge] captcha resolvido ({src}, dd_len={}, set_cookie={set_ok}); reenviando requisicao", val.len());
                                override_dd = Some(val);
                                pending_dd_cookie = Some(cookie_str.to_string());
                                window.set_visible(false);
                                ready = false;
                                retried_ids.insert(cap.id);
                                queue.push_front(cap.cmd);
                                let _ = webview.load_url("https://soundcloud.com/discover");
                            }
                        }
                        return;
                    }
                    // 2) Normal fetch response
                    let Some(id) = v["id"].as_u64() else { return };
                    let status = v["status"].as_u64();
                    let dd_len = v["dd_len"].as_u64().unwrap_or(0);
                    let captcha_url = v["captcha_url"]
                        .as_str()
                        .filter(|u| u.starts_with("https://") && u.contains("captcha-delivery.com"));
                    let orig_cmd = in_flight.remove(&id);
                    let was_retry = retried_ids.contains(&id);

                    if was_retry {
                        eprintln!("[bridge] resposta apos captcha: id={id} status={} dd_len={dd_len} has_captcha={}", status.unwrap_or(0), captcha_url.is_some());
                    }

                    if status == Some(403) && captcha_url.is_some() && !was_retry {
                        if let (Some(cap_url), Some(orig)) = (captcha_url, orig_cmd) {
                            if active_captcha.is_none() {
                                eprintln!("[bridge] DataDome captcha detectado (dd_len={dd_len}); abrindo verificacao");
                                window.set_title("SCloud — Verificação SoundCloud");
                                window.set_visible(true);
                                window.set_focus();
                                let _ = webview.load_url(cap_url);
                                active_captcha = Some(ActiveCaptcha {
                                    cmd: orig,
                                    id,
                                    started_at: std::time::Instant::now(),
                                });
                            } else {
                                // Captcha already open for another request; re-queue to run after it completes
                                retried_ids.insert(id);
                                queue.push_back(orig);
                            }
                            return;
                        }
                    }

                    retried_ids.remove(&id);
                    if let Some(err) = v["error"].as_str() {
                        emit_stdout(&serde_json::json!({ "id": id, "error": err }));
                    } else {
                        emit_stdout(&serde_json::json!({ "id": id, "status": status.unwrap_or(0) }));
                    }
                } else if ready && active_captcha.is_none() {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&cmd) {
                        if let Some(id) = v["id"].as_u64() {
                            in_flight.insert(id, cmd.clone());
                        }
                    }
                    let dd = override_dd.clone().or_else(|| get_datadome(&webview));
                    if let Some(js) = script(&cmd, dd.as_deref()) {
                        let _ = webview.evaluate_script(&js);
                    }
                } else {
                    queue.push_back(cmd);
                }
            }
            _ => {}
        }
    });
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn run_bridge() {
    std::process::exit(1);
}

/// Append a diagnostic line to ~/.local/share/SCloud/bridge-error.log.
pub fn log_bridge_error(msg: &str) {
    if let Some(dir) = dirs::data_local_dir().map(|d| d.join("SCloud")) {
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("bridge-error.log"))
        {
            let _ = writeln!(f, "[bridge] {msg}");
        }
    }
}
