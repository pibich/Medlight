// Prevents additional console window on Windows in release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    collections::HashSet,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    webview::WebviewBuilder,
    window::WindowBuilder,
    LogicalPosition, LogicalSize, Manager, WebviewUrl, WindowEvent,
};

const TOOLBAR_HEIGHT: f64 = 44.0;
static ALWAYS_ON_TOP: AtomicBool = AtomicBool::new(false);
static ADBLOCK_ENABLED: AtomicBool = AtomicBool::new(true);

struct AppConfig {
    dns: Mutex<String>,
    startup_dns: String,
    config_path: PathBuf,
    sys: Mutex<System>,
}

const ADBLOCK_INIT_SCRIPT: &str = r#"
(function() {
  // Only run AdBlock on media playback hosts; never touch login/OAuth/CAPTCHA domains
  const host = (window.location && window.location.hostname) || '';
  const isMediaHost =
    host === 'www.youtube.com' ||
    host === 'm.youtube.com' ||
    host === 'music.youtube.com' ||
    host === 'open.spotify.com' ||
    host === 'www.twitch.tv' ||
    host === 'm.twitch.tv' ||
    host === 'www.bilibili.com' ||
    host === 'www.bilibili.tv';
  if (!isMediaHost) return;

  if (window.__MEDLIGHT_ADBLOCK_INIT__) return;
  window.__MEDLIGHT_ADBLOCK_INIT__ = true;
  window.__MEDLIGHT_ADBLOCK__ = true;

  const AD_PATTERNS = [
    /doubleclick\.net/i,
    /googlesyndication\.com/i,
    /googleadservices\.com/i,
    /adservice\.google\./i,
    /imasdk\.googleapis\.com/i,
    /amazon-adsystem\.com/i,
    /youtube\.com\/pagead\//i,
    /youtube\.com\/api\/stats\/ads/i,
    /youtube\.com\/ptracking/i,
    /adeventtracker\.spotify\.com/i,
    /spclient\.wg\.spotify\.com\/ads\//i,
    /audio-ak-spotify-com\.akamaized\.net\/.*ad/i,
    /spade\.twitch\.tv/i,
    /cm\.bilibili\.com/i
  ];

  const isAdUrl = (url) => {
    if (!url || typeof url !== 'string') return false;
    return AD_PATTERNS.some((re) => re.test(url));
  };

  // Patch fetch
  const origFetch = window.fetch;
  if (origFetch) {
    window.fetch = function(input, init) {
      if (window.__MEDLIGHT_ADBLOCK__) {
        const url = typeof input === 'string' ? input : (input && input.url);
        if (isAdUrl(url)) {
          return Promise.resolve(new Response('', { status: 204 }));
        }
      }
      return origFetch.apply(this, arguments);
    };
  }

  // Patch XHR
  const origOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function(method, url) {
    this.__medlightBlocked = window.__MEDLIGHT_ADBLOCK__ && isAdUrl(String(url));
    return origOpen.apply(this, arguments);
  };
  const origSend = XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.send = function() {
    if (this.__medlightBlocked) {
      try { this.abort(); } catch (_) {}
      return;
    }
    return origSend.apply(this, arguments);
  };

  // Cosmetic CSS for YouTube & YouTube Music ads
  const AD_CSS = `
    ytd-ad-slot-renderer,
    ytd-banner-promo-renderer,
    ytd-promoted-sparkles-web-renderer,
    ytd-display-ad-renderer,
    ytd-companion-slot-renderer,
    ytd-action-companion-ad-renderer,
    ytd-in-feed-ad-layout-renderer,
    #player-ads,
    .video-ads,
    .ytp-ad-module,
    .ytp-ad-overlay-container,
    ytmusic-mealbar-promo-renderer,
    ytmusic-statement-banner-renderer {
      display: none !important;
    }
  `;

  function ensureStyle() {
    let style = document.getElementById('medlight-adblock-css');
    if (!style && document.head) {
      style = document.createElement('style');
      style.id = 'medlight-adblock-css';
      style.textContent = AD_CSS;
      document.head.appendChild(style);
    }
    if (style) {
      style.disabled = !window.__MEDLIGHT_ADBLOCK__;
    }
  }

  window.__medlightSetAdblock = function(enabled) {
    window.__MEDLIGHT_ADBLOCK__ = !!enabled;
    ensureStyle();
  };

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', ensureStyle);
  } else {
    ensureStyle();
  }

  // Auto-skip YouTube video ads
  setInterval(() => {
    if (!window.__MEDLIGHT_ADBLOCK__) return;
    ensureStyle();

    const skipBtn = document.querySelector(
      '.ytp-skip-ad-button, .ytp-ad-skip-button, .ytp-ad-skip-button-modern'
    );
    if (skipBtn) {
      skipBtn.click();
    }

    const player = document.querySelector('.html5-video-player');
    if (player && player.classList.contains('ad-showing')) {
      const video = player.querySelector('video');
      if (video && isFinite(video.duration) && video.duration > 0) {
        video.muted = true;
        video.currentTime = video.duration;
      }
    }
  }, 500);
})();
"#;

#[derive(Clone, Copy)]
enum MediaService {
    Spotify,
    YouTube,
    YouTubeMusic,
    Twitch,
    Bilibili,
    Bstation,
}

impl MediaService {
    fn from_key(key: &str) -> Option<Self> {
        match key {
            "spotify" | "svc_spotify" => Some(MediaService::Spotify),
            "youtube" | "svc_youtube" => Some(MediaService::YouTube),
            "ytmusic" | "svc_ytmusic" => Some(MediaService::YouTubeMusic),
            "twitch" | "svc_twitch" => Some(MediaService::Twitch),
            "bilibili" | "svc_bilibili" => Some(MediaService::Bilibili),
            "bstation" | "svc_bstation" => Some(MediaService::Bstation),
            _ => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            MediaService::Spotify => "spotify",
            MediaService::YouTube => "youtube",
            MediaService::YouTubeMusic => "ytmusic",
            MediaService::Twitch => "twitch",
            MediaService::Bilibili => "bilibili",
            MediaService::Bstation => "bstation",
        }
    }

    fn url(self) -> &'static str {
        match self {
            MediaService::Spotify => "https://open.spotify.com",
            MediaService::YouTube => "https://www.youtube.com",
            MediaService::YouTubeMusic => "https://music.youtube.com",
            MediaService::Twitch => "https://www.twitch.tv",
            MediaService::Bilibili => "https://www.bilibili.com",
            MediaService::Bstation => "https://www.bilibili.tv",
        }
    }

    fn title(self) -> &'static str {
        match self {
            MediaService::Spotify => "Medlight — Spotify",
            MediaService::YouTube => "Medlight — YouTube",
            MediaService::YouTubeMusic => "Medlight — YouTube Music",
            MediaService::Twitch => "Medlight — Twitch",
            MediaService::Bilibili => "Medlight — Bilibili",
            MediaService::Bstation => "Medlight — Bstation",
        }
    }
}

fn load_settings(path: &PathBuf) -> (bool, String) {
    let mut adblock = true;
    let mut dns = "cloudflare".to_string();

    if let Ok(content) = fs::read_to_string(path) {
        for line in content.lines() {
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "adblock" => adblock = v.trim() == "true",
                    "dns" => {
                        let val = v.trim();
                        if matches!(val, "cloudflare" | "adguard" | "system") {
                            dns = val.to_string();
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    (adblock, dns)
}

fn save_settings(path: &PathBuf, adblock: bool, dns: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let body = format!("adblock={}\ndns={}\n", adblock, dns);
    let _ = fs::write(path, body);
}

fn apply_browser_args(dns: &str) {
    let mut args: Vec<&str> = vec!["--disable-popup-blocking"];
    match dns {
        "cloudflare" => {
            args.push("--dns-over-https-mode=secure");
            args.push("--dns-over-https-templates=https://cloudflare-dns.com/dns-query");
        }
        "adguard" => {
            args.push("--dns-over-https-mode=secure");
            args.push("--dns-over-https-templates=https://dns.adguard-dns.com/dns-query");
        }
        _ => {}
    }

    let existing = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGS").unwrap_or_default();
    let joined = args.join(" ");
    let combined = if existing.is_empty() {
        joined
    } else {
        format!("{} {}", existing, joined)
    };
    std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGS", combined);
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn toggle_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_window("main") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
        } else {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    }
}

fn switch_service(app: &tauri::AppHandle, service: MediaService) {
    if let Some(content) = app.get_webview("content") {
        if let Ok(url) = service.url().parse() {
            let _ = content.navigate(url);
        }
    }
    if let Some(toolbar) = app.get_webview("toolbar") {
        let _ = toolbar.eval(&format!("window.setActiveService('{}')", service.key()));
    }
    if let Some(window) = app.get_window("main") {
        let _ = window.set_title(service.title());
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn toggle_always_on_top(app: &tauri::AppHandle) {
    let next = !ALWAYS_ON_TOP.load(Ordering::Relaxed);
    ALWAYS_ON_TOP.store(next, Ordering::Relaxed);
    if let Some(window) = app.get_window("main") {
        let _ = window.set_always_on_top(next);
    }
    if let Some(toolbar) = app.get_webview("toolbar") {
        let _ = toolbar.eval(&format!("window.setAlwaysOnTop({})", next));
    }
}

fn layout_webviews(window: &tauri::Window, logical_width: f64, logical_height: f64) {
    let content_height = (logical_height - TOOLBAR_HEIGHT).max(0.0);
    if let Some(toolbar) = window.app_handle().get_webview("toolbar") {
        let _ = toolbar.set_position(LogicalPosition::new(0.0, 0.0));
        let _ = toolbar.set_size(LogicalSize::new(logical_width, TOOLBAR_HEIGHT));
    }
    if let Some(content) = window.app_handle().get_webview("content") {
        let _ = content.set_position(LogicalPosition::new(0.0, TOOLBAR_HEIGHT));
        let _ = content.set_size(LogicalSize::new(logical_width, content_height));
    }
}

#[cfg(target_os = "windows")]
fn get_private_working_set_bytes(pid: u32) -> Option<u64> {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    #[repr(C)]
    struct ProcessMemoryCountersEx2 {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
        private_working_set_size: usize,
        shared_commit_usage: u64,
    }

    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
        fn CloseHandle(object: *mut c_void) -> i32;
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            ppsmem_counters: *mut ProcessMemoryCountersEx2,
            cb: u32,
        ) -> i32;
    }

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut counters: ProcessMemoryCountersEx2 = zeroed();
        counters.cb = size_of::<ProcessMemoryCountersEx2>() as u32;
        let ok = K32GetProcessMemoryInfo(handle, &mut counters, counters.cb);
        CloseHandle(handle);
        if ok != 0 {
            Some(counters.private_working_set_size as u64)
        } else {
            None
        }
    }
}

#[tauri::command]
fn get_ram_mb(state: tauri::State<'_, AppConfig>) -> u64 {
    let mut sys = state.sys.lock().unwrap();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing(),
    );

    let root_pid = Pid::from_u32(std::process::id());
    let mut tree: HashSet<Pid> = HashSet::new();
    tree.insert(root_pid);

    // Collect all descendant processes (e.g., msedgewebview2.exe child processes)
    loop {
        let mut added = false;
        for (&pid, proc_) in sys.processes() {
            if !tree.contains(&pid) {
                if let Some(parent) = proc_.parent() {
                    if tree.contains(&parent) {
                        tree.insert(pid);
                        added = true;
                    }
                }
            }
        }
        if !added {
            break;
        }
    }

    let total_bytes: u64 = tree
        .iter()
        .map(|pid| {
            #[cfg(target_os = "windows")]
            {
                get_private_working_set_bytes(pid.as_u32()).unwrap_or(0)
            }
            #[cfg(not(target_os = "windows"))]
            {
                sys.process(*pid).map(|p| p.memory()).unwrap_or(0)
            }
        })
        .sum();

    (total_bytes + 524_288) / 1_048_576
}

#[tauri::command]
fn get_settings(state: tauri::State<'_, AppConfig>) -> (bool, String, bool) {
    let adblock = ADBLOCK_ENABLED.load(Ordering::Relaxed);
    let dns = state.dns.lock().unwrap().clone();
    let restart_needed = dns != state.startup_dns;
    (adblock, dns, restart_needed)
}

#[tauri::command]
fn toggle_adblock(app: tauri::AppHandle, state: tauri::State<'_, AppConfig>) -> bool {
    let next = !ADBLOCK_ENABLED.load(Ordering::Relaxed);
    ADBLOCK_ENABLED.store(next, Ordering::Relaxed);
    let dns = state.dns.lock().unwrap().clone();
    save_settings(&state.config_path, next, &dns);
    if let Some(content) = app.get_webview("content") {
        let _ = content.eval(&format!("window.__medlightSetAdblock && window.__medlightSetAdblock({})", next));
    }
    next
}

#[tauri::command]
fn cycle_dns(state: tauri::State<'_, AppConfig>) -> (String, bool) {
    let mut dns = state.dns.lock().unwrap();
    let next = match dns.as_str() {
        "cloudflare" => "adguard",
        "adguard" => "system",
        _ => "cloudflare",
    };
    *dns = next.to_string();
    let adblock = ADBLOCK_ENABLED.load(Ordering::Relaxed);
    save_settings(&state.config_path, adblock, &dns);
    let restart_needed = *dns != state.startup_dns;
    (dns.clone(), restart_needed)
}

#[tauri::command]
fn switch_service_cmd(app: tauri::AppHandle, service: String) {
    if let Some(svc) = MediaService::from_key(&service) {
        switch_service(&app, svc);
    }
}

#[tauri::command]
fn nav_back(app: tauri::AppHandle) {
    if let Some(content) = app.get_webview("content") {
        let _ = content.eval("window.history.back()");
    }
}

#[tauri::command]
fn nav_forward(app: tauri::AppHandle) {
    if let Some(content) = app.get_webview("content") {
        let _ = content.eval("window.history.forward()");
    }
}

#[tauri::command]
fn nav_reload(app: tauri::AppHandle) {
    if let Some(content) = app.get_webview("content") {
        let _ = content.eval("window.location.reload()");
    }
}

#[tauri::command]
fn toggle_aot(app: tauri::AppHandle) {
    toggle_always_on_top(&app);
}

fn handle_tray_action(app: &tauri::AppHandle, id: &str) {
    match id {
        "svc_spotify" => switch_service(app, MediaService::Spotify),
        "svc_youtube" => switch_service(app, MediaService::YouTube),
        "svc_ytmusic" => switch_service(app, MediaService::YouTubeMusic),
        "svc_twitch" => switch_service(app, MediaService::Twitch),
        "svc_bilibili" => switch_service(app, MediaService::Bilibili),
        "svc_bstation" => switch_service(app, MediaService::Bstation),
        "view_aot" => toggle_always_on_top(app),
        "toggle" => toggle_main_window(app),
        "quit" => app.exit(0),
        _ => {}
    }
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .invoke_handler(tauri::generate_handler![
            get_ram_mb,
            get_settings,
            toggle_adblock,
            cycle_dns,
            switch_service_cmd,
            nav_back,
            nav_forward,
            nav_reload,
            toggle_aot,
        ])
        .setup(|app| {
            let config_path = app
                .path()
                .app_config_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join("settings.cfg");
            let (adblock, dns) = load_settings(&config_path);
            ADBLOCK_ENABLED.store(adblock, Ordering::Relaxed);
            apply_browser_args(&dns);

            app.manage(AppConfig {
                dns: Mutex::new(dns.clone()),
                startup_dns: dns,
                config_path,
                sys: Mutex::new(System::new()),
            });

            let url = MediaService::Spotify
                .url()
                .parse()
                .expect("valid default URL");

            let initial_width = 1280.0;
            let initial_height = 800.0;

            let window = WindowBuilder::new(app, "main")
                .title(MediaService::Spotify.title())
                .inner_size(initial_width, initial_height)
                .min_inner_size(800.0, 600.0)
                .center()
                .build()?;

            let scale = window.scale_factor().unwrap_or(1.0);
            let current_size = window
                .inner_size()
                .map(|s| s.to_logical::<f64>(scale))
                .unwrap_or_else(|_| LogicalSize::new(initial_width, initial_height));

            let toolbar_builder =
                WebviewBuilder::new("toolbar", WebviewUrl::App("index.html".into()));
            window.add_child(
                toolbar_builder,
                LogicalPosition::new(0.0, 0.0),
                LogicalSize::new(current_size.width, TOOLBAR_HEIGHT),
            )?;

            #[cfg(target_os = "windows")]
            const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
            #[cfg(target_os = "macos")]
            const DESKTOP_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
            #[cfg(target_os = "linux")]
            const DESKTOP_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

            let content_builder = WebviewBuilder::new("content", WebviewUrl::External(url))
                .user_agent(DESKTOP_UA)
                .on_new_window(|_url, _features| tauri::webview::NewWindowResponse::Allow)
                .initialization_script(ADBLOCK_INIT_SCRIPT)
                .on_page_load(|webview, _payload| {
                    let enabled = ADBLOCK_ENABLED.load(Ordering::Relaxed);
                    let _ = webview.eval(&format!(
                        "window.__medlightSetAdblock && window.__medlightSetAdblock({})",
                        enabled
                    ));
                });

            window.add_child(
                content_builder,
                LogicalPosition::new(0.0, TOOLBAR_HEIGHT),
                LogicalSize::new(
                    current_size.width,
                    (current_size.height - TOOLBAR_HEIGHT).max(0.0),
                ),
            )?;

            // System Tray Menu
            let t_spotify = MenuItem::with_id(app, "svc_spotify", "Spotify", true, None::<&str>)?;
            let t_youtube = MenuItem::with_id(app, "svc_youtube", "YouTube", true, None::<&str>)?;
            let t_ytmusic =
                MenuItem::with_id(app, "svc_ytmusic", "YouTube Music", true, None::<&str>)?;
            let t_twitch = MenuItem::with_id(app, "svc_twitch", "Twitch", true, None::<&str>)?;
            let t_bilibili =
                MenuItem::with_id(app, "svc_bilibili", "Bilibili", true, None::<&str>)?;
            let t_bstation =
                MenuItem::with_id(app, "svc_bstation", "Bstation", true, None::<&str>)?;
            let t_sep1 = PredefinedMenuItem::separator(app)?;
            let t_aot =
                MenuItem::with_id(app, "view_aot", "Toggle Always on Top", true, None::<&str>)?;
            let t_toggle =
                MenuItem::with_id(app, "toggle", "Show / Hide", true, None::<&str>)?;
            let t_sep2 = PredefinedMenuItem::separator(app)?;
            let t_quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;

            let tray_menu = Menu::with_items(
                app,
                &[
                    &t_spotify,
                    &t_youtube,
                    &t_ytmusic,
                    &t_twitch,
                    &t_bilibili,
                    &t_bstation,
                    &t_sep1,
                    &t_aot,
                    &t_toggle,
                    &t_sep2,
                    &t_quit,
                ],
            )?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&tray_menu)
                .tooltip("Medlight")
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| handle_tray_action(app, event.id.as_ref()))
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        toggle_main_window(tray.app_handle());
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }

            tray_builder.build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            match event {
                WindowEvent::Resized(size) => {
                    let scale = window.scale_factor().unwrap_or(1.0);
                    let logical = size.to_logical::<f64>(scale);
                    layout_webviews(window, logical.width, logical.height);
                }
                WindowEvent::CloseRequested { api, .. } => {
                    // Minimize to tray instead of closing when clicking the X button
                    api.prevent_close();
                    let _ = window.hide();
                }
                _ => {}
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
