// Prevents additional console window on Windows in release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    webview::{PageLoadEvent, WebviewBuilder, WebviewWindowBuilder},
    window::{Color, WindowBuilder},
    LogicalPosition, LogicalSize, Manager, WebviewUrl, WindowEvent,
};

const TOOLBAR_HEIGHT: f64 = 42.0;
const TRAY_ID: &str = "main-tray";

static ALWAYS_ON_TOP: AtomicBool = AtomicBool::new(false);
static ADBLOCK_ENABLED: AtomicBool = AtomicBool::new(true);
static ACTIVE_SITE_ADBLOCK: AtomicBool = AtomicBool::new(true);
static TOOLBAR_EXPANDED: AtomicBool = AtomicBool::new(false);

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SiteEntry {
    id: String,
    name: String,
    url: String,
    color: String,
    #[serde(default)]
    builtin_icon: Option<String>,
    #[serde(default = "default_true")]
    adblock: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedConfig {
    adblock: bool,
    dns: String,
    active_site_id: String,
    sites: Vec<SiteEntry>,
}

struct AppConfig {
    config: Mutex<PersistedConfig>,
    startup_dns: String,
    config_path: PathBuf,
    #[cfg(target_os = "windows")]
    eb_webview_dir: PathBuf,
    sys: Mutex<System>,
}

const ADBLOCK_INIT_SCRIPT: &str = r#"
(function() {
  // Never touch login/OAuth/CAPTCHA domains
  const host = ((window.location && window.location.hostname) || '').toLowerCase();
  const AUTH_EXCLUDED = [
    'accounts.google.com',
    'accounts.spotify.com',
    'login.live.com',
    'login.microsoftonline.com',
    'appleid.apple.com',
    'passport.bilibili.com',
    'id.twitch.tv',
    'challenges.cloudflare.com',
    'hcaptcha.com',
    'recaptcha.net'
  ];
  if (AUTH_EXCLUDED.some((d) => host === d || host.endsWith('.' + d))) return;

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
    /cm\.bilibili\.com/i,
    /popads\.net/i,
    /popcash\.net/i,
    /propellerads\.com/i,
    /exoclick\.com/i,
    /exosrv\.com/i,
    /realsrv\.com/i,
    /adsterra\.com/i,
    /highperformanceformat\.com/i,
    /effectivegatecpm\.com/i,
    /profitablegate/i,
    /juicyads\.com/i,
    /trafficjunky\./i,
    /hilltopads\./i,
    /clickadu\./i,
    /monetag\./i,
    /tsyndicate\.com/i,
    /adtng\.com/i,
    /a-ads\.com/i,
    /mgid\.com/i,
    /acscdn\.com/i,
    /onclickperformance/i,
    /onclickalgo/i,
    /histats\.com/i,
    /bet365|1xbet|slotgacor|judi/i
  ];

  const isAdUrl = (url) => {
    if (!url || typeof url !== 'string') return false;
    return AD_PATTERNS.some((re) => re.test(url));
  };

  // Block popup ads via window.open when AdBlock is active (preserve OAuth/login popups)
  const origOpenWin = window.open;
  window.open = function(url, target, features) {
    if (window.__MEDLIGHT_ADBLOCK__) {
      const s = String(url || '').trim();
      const isAuthPopup = /accounts\.google\.com|accounts\.spotify\.com|login\.live\.com|login\.microsoftonline\.com|appleid\.apple\.com|id\.twitch\.tv|passport\.bilibili\.com|oauth|\/login|\/signin/i.test(s);
      if (!isAuthPopup) {
        return null;
      }
    }
    return origOpenWin ? origOpenWin.apply(this, arguments) : null;
  };

  // Block programmatic <a target="_blank"> popunder clicks
  const origAnchorClick = HTMLAnchorElement.prototype.click;
  HTMLAnchorElement.prototype.click = function() {
    if (window.__MEDLIGHT_ADBLOCK__) {
      const href = this.getAttribute('href') || this.href || '';
      if (isAdUrl(href) || (this.target === '_blank' && href && !href.includes(host))) {
        return;
      }
    }
    return origAnchorClick.apply(this, arguments);
  };

  // Capture-phase click shield against invisible overlay / popunder links
  window.addEventListener('click', (e) => {
    if (!window.__MEDLIGHT_ADBLOCK__) return;
    const a = e.target && e.target.closest ? e.target.closest('a') : null;
    if (a) {
      const href = a.getAttribute('href') || a.href || '';
      if (isAdUrl(href)) {
        e.preventDefault();
        e.stopImmediatePropagation();
        return;
      }
    }
  }, true);

  // Block dynamic ad <script> and <iframe> injection
  const origAppendChild = Node.prototype.appendChild;
  Node.prototype.appendChild = function(node) {
    if (window.__MEDLIGHT_ADBLOCK__ && node && node.tagName) {
      const tag = node.tagName.toUpperCase();
      if (tag === 'SCRIPT' || tag === 'IFRAME') {
        const src = (node.getAttribute && node.getAttribute('src')) || node.src || '';
        if (isAdUrl(src)) {
          return node;
        }
      }
    }
    return origAppendChild.apply(this, arguments);
  };

  const origInsertBefore = Node.prototype.insertBefore;
  Node.prototype.insertBefore = function(node, ref) {
    if (window.__MEDLIGHT_ADBLOCK__ && node && node.tagName) {
      const tag = node.tagName.toUpperCase();
      if (tag === 'SCRIPT' || tag === 'IFRAME') {
        const src = (node.getAttribute && node.getAttribute('src')) || node.src || '';
        if (isAdUrl(src)) {
          return node;
        }
      }
    }
    return origInsertBefore.apply(this, arguments);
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

  // Cosmetic CSS for common video, banner & floating/sticky ads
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
    ytmusic-statement-banner-renderer,
    .ads-banner,
    .ad-banner,
    .floating-ads,
    .sticky-ads,
    .iklan,
    [class*="iklan"],
    [id*="iklan"],
    iframe[src*="adsterra"],
    iframe[src*="exoclick"],
    iframe[src*="realsrv"],
    iframe[src*="juicyads"],
    iframe[src*="a-ads"],
    iframe[src*="highperformanceformat"] {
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

  // Remove banner/overlay ads and ad iframes dynamically (lightweight DOM sweep)
  function cleanAds(root) {
    if (!window.__MEDLIGHT_ADBLOCK__ || !root || !root.querySelectorAll) return;

    // 1. Remove ad iframes
    root.querySelectorAll('iframe').forEach((el) => {
      const src = el.getAttribute('src') || '';
      if (isAdUrl(src)) {
        el.remove();
      }
    });

    // 2. Remove external banner links wrapping animated/banner images (common on streaming sites)
    root.querySelectorAll('a[href]').forEach((a) => {
      const href = a.getAttribute('href') || '';
      if (isAdUrl(href)) {
        a.remove();
        return;
      }
      if (a.target === '_blank' && href.startsWith('http') && !href.includes(host)) {
        const img = a.querySelector('img');
        if (img && !a.closest('video, .video-player, [class*="player"]')) {
          const src = (img.getAttribute('src') || '').toLowerCase();
          if (src.endsWith('.gif') || src.includes('banner') || src.includes('ads') || src.includes('iklan') || src.includes('promo')) {
            a.remove();
          }
        }
      }
    });
    // 3. Remove floating/fixed high-z-index ad overlays (e.g. Social Bar, In-Page Push, fake CAPTCHA ads)
    const candidates = root === document && document.body
      ? Array.from(document.body.children)
      : (root.nodeType === 1 ? [root] : []);

    for (const el of candidates) {
      if (!el || el.nodeType !== 1) continue;
      if (el.tagName === 'HEADER' || el.tagName === 'NAV' || el.tagName === 'MAIN' || el.tagName === 'FOOTER') continue;
      const style = window.getComputedStyle(el);
      const pos = style.position;
      const z = parseInt(style.zIndex, 10) || 0;

      if (pos === 'fixed' && z >= 9999) {
        const text = (el.innerText || '').trim();
        const isFakeCaptchaAd = /show content/i.test(text) && /not a robot/i.test(text);
        const hasExtLink = Array.from(el.querySelectorAll('a[href]')).some((a) => {
          const h = a.getAttribute('href') || '';
          return h.startsWith('http') && !h.includes(host);
        });
        const isMaxZAd = z >= 2147483640 && (hasExtLink || el.querySelector('iframe, img') || isFakeCaptchaAd);
        if (isFakeCaptchaAd || isMaxZAd || (z >= 99999 && hasExtLink && el.offsetHeight < 360)) {
          el.remove();
          continue;
        }
      }
    }

    // 4. Remove in-page push / widget ads labeled with an "Ad" badge (e.g. inside chat/widgets)
    root.querySelectorAll('div, span, a').forEach((badge) => {
      if (badge.children.length === 0 && badge.textContent && badge.textContent.trim() === 'Ad') {
        const card = badge.closest('div[style*="position"], div[class*="ad"], div[id*="ad"]');
        if (card && card.offsetHeight > 20 && card.offsetHeight < 220 && card.offsetWidth < 420) {
          card.remove();
        }
      }
    });
  }

  function startObserver() {
    ensureStyle();
    cleanAds(document);
    if (!document.body) return;
    const obs = new MutationObserver((mutations) => {
      if (!window.__MEDLIGHT_ADBLOCK__) return;
      for (const m of mutations) {
        for (const node of m.addedNodes) {
          if (node.nodeType === 1) {
            if (node.tagName === 'IFRAME' && isAdUrl(node.getAttribute('src') || '')) {
              node.remove();
            } else if (node.querySelectorAll) {
              cleanAds(node);
            }
          }
        }
      }
    });
    obs.observe(document.body, { childList: true, subtree: true });
  }

  window.__medlightSetAdblock = function(enabled) {
    window.__MEDLIGHT_ADBLOCK__ = !!enabled;
    ensureStyle();
    if (enabled) cleanAds(document);
  };

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', startObserver);
  } else {
    startObserver();
  }

  // Auto-skip YouTube video ads when on YouTube
  if (host.includes('youtube.com')) {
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
  }
})();
"#;

fn default_sites() -> Vec<SiteEntry> {
    vec![
        SiteEntry {
            id: "spotify".into(),
            name: "Spotify".into(),
            url: "https://open.spotify.com".into(),
            color: "#1DB954".into(),
            builtin_icon: Some("spotify".into()),
            adblock: true,
        },
        SiteEntry {
            id: "youtube".into(),
            name: "YouTube".into(),
            url: "https://www.youtube.com".into(),
            color: "#FF0000".into(),
            builtin_icon: Some("youtube".into()),
            adblock: true,
        },
        SiteEntry {
            id: "ytmusic".into(),
            name: "YouTube Music".into(),
            url: "https://music.youtube.com".into(),
            color: "#FF0033".into(),
            builtin_icon: Some("ytmusic".into()),
            adblock: true,
        },
        SiteEntry {
            id: "twitch".into(),
            name: "Twitch".into(),
            url: "https://www.twitch.tv".into(),
            color: "#9146FF".into(),
            builtin_icon: Some("twitch".into()),
            adblock: true,
        },
        SiteEntry {
            id: "bilibili".into(),
            name: "Bilibili".into(),
            url: "https://www.bilibili.com".into(),
            color: "#00A1D6".into(),
            builtin_icon: Some("bilibili".into()),
            adblock: true,
        },
        SiteEntry {
            id: "bstation".into(),
            name: "Bstation".into(),
            url: "https://www.bilibili.tv".into(),
            color: "#FB7299".into(),
            builtin_icon: Some("bstation".into()),
            adblock: true,
        },
    ]
}

fn normalize_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "https://example.com".into();
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://{}", trimmed)
    }
}

fn load_legacy_settings(path: &PathBuf) -> (bool, String) {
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

fn load_config(config_dir: &Path) -> PersistedConfig {
    let json_path = config_dir.join("config.json");
    if let Ok(content) = fs::read_to_string(&json_path) {
        if let Ok(mut cfg) = serde_json::from_str::<PersistedConfig>(&content) {
            if cfg.dns == "warp" {
                cfg.dns = "cloudflare".into();
            }
            if cfg.sites.is_empty() {
                cfg.sites = default_sites();
            }
            if !cfg.sites.iter().any(|s| s.id == cfg.active_site_id) {
                cfg.active_site_id = cfg.sites[0].id.clone();
            }
            return cfg;
        }
    }

    let legacy_path = config_dir.join("settings.cfg");
    let (adblock, dns) = load_legacy_settings(&legacy_path);
    let sites = default_sites();
    let active_site_id = sites[0].id.clone();
    let cfg = PersistedConfig {
        adblock,
        dns,
        active_site_id,
        sites,
    };
    save_config(&json_path, &cfg);
    cfg
}

fn save_config(path: &PathBuf, cfg: &PersistedConfig) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(body) = serde_json::to_string_pretty(cfg) {
        let _ = fs::write(path, body);
    }
}

fn effective_adblock() -> bool {
    ADBLOCK_ENABLED.load(Ordering::Relaxed) && ACTIVE_SITE_ADBLOCK.load(Ordering::Relaxed)
}

fn sync_content_adblock(app: &tauri::AppHandle) {
    let enabled = effective_adblock();
    if let Some(content) = app.get_webview("content") {
        let _ = content.eval(format!(
            "window.__medlightSetAdblock && window.__medlightSetAdblock({})",
            enabled
        ));
    }
}

#[cfg(target_os = "windows")]
fn apply_webview2_doh_local_state(eb_webview_dir: &Path, dns: &str) {
    let _ = fs::create_dir_all(eb_webview_dir);
    let local_state_path = eb_webview_dir.join("Local State");

    let mut root: serde_json::Value = fs::read_to_string(&local_state_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|v: &serde_json::Value| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}));

    let doh_obj = match dns {
        "cloudflare" => serde_json::json!({
            "mode": "secure",
            "templates": "https://1.1.1.1/dns-query"
        }),
        "adguard" => serde_json::json!({
            "mode": "secure",
            "templates": "https://94.140.14.14/dns-query"
        }),
        _ => serde_json::json!({
            "mode": "off",
            "templates": ""
        }),
    };

    if let Some(map) = root.as_object_mut() {
        map.insert("dns_over_https".into(), doh_obj);
    }

    if let Ok(serialized) = serde_json::to_string(&root) {
        let _ = fs::write(&local_state_path, serialized);
    }
}

#[cfg(target_os = "windows")]
fn apply_browser_args() {
    let args = "--disable-popup-blocking --enable-features=EncryptedClientHello,UseDnsHttpsSvcb,UseDnsHttpsSvcbAlpn";
    let existing = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGS").unwrap_or_default();
    let combined = if existing.is_empty() {
        args.to_string()
    } else {
        format!("{} {}", existing, args)
    };
    std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGS", combined);
}

#[cfg(target_os = "linux")]
fn apply_linux_webkit_tuning() {
    // Prevent WebKitGTK DMA-BUF stutter / blank frames on NVIDIA & Wayland
    if std::env::var("WEBKIT_DISABLE_DMABUF_RENDERER").is_err() {
        let is_wayland = std::env::var("WAYLAND_DISPLAY").is_ok();
        let is_nvidia = Path::new("/proc/driver/nvidia/version").exists();
        if is_wayland || is_nvidia {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
    }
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

fn switch_to_site(app: &tauri::AppHandle, site_id: &str) {
    let site_opt = {
        let state = app.state::<AppConfig>();
        let mut cfg = state.config.lock().unwrap();
        if let Some(found) = cfg.sites.iter().find(|s| s.id == site_id).cloned() {
            cfg.active_site_id = found.id.clone();
            save_config(&state.config_path, &cfg);
            Some(found)
        } else {
            None
        }
    };

    if let Some(site) = site_opt {
        ACTIVE_SITE_ADBLOCK.store(site.adblock, Ordering::Relaxed);
        if let Some(content) = app.get_webview("content") {
            let normalized = normalize_url(&site.url);
            if let Ok(url) = normalized.parse() {
                let _ = content.navigate(url);
            }
        }
        sync_content_adblock(app);
        if let Some(toolbar) = app.get_webview("toolbar") {
            if let (Ok(id_json), Ok(color_json)) = (
                serde_json::to_string(&site.id),
                serde_json::to_string(&site.color),
            ) {
                let _ = toolbar.eval(format!(
                    "window.setActiveSite && window.setActiveSite({}); window.startPageTransition && window.startPageTransition({});",
                    id_json, color_json
                ));
            }
        }
        if let Some(window) = app.get_window("main") {
            let _ = window.set_title(&format!("Medlight — {}", site.name));
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    }
}

fn toggle_always_on_top(app: &tauri::AppHandle) {
    let next = !ALWAYS_ON_TOP.load(Ordering::Relaxed);
    ALWAYS_ON_TOP.store(next, Ordering::Relaxed);
    if let Some(window) = app.get_window("main") {
        let _ = window.set_always_on_top(next);
    }
    if let Some(toolbar) = app.get_webview("toolbar") {
        let _ = toolbar.eval(format!(
            "window.setAlwaysOnTop && window.setAlwaysOnTop({})",
            next
        ));
    }
}

fn is_ad_navigation_url(url: &tauri::Url) -> bool {
    let full = url.as_str().to_ascii_lowercase();
    const BLOCKED_SUBSTRINGS: &[&str] = &[
        "doubleclick.net",
        "googlesyndication.com",
        "googleadservices.com",
        "popads.net",
        "popcash.net",
        "propellerads.com",
        "exoclick.com",
        "exosrv.com",
        "realsrv.com",
        "adsterra.com",
        "highperformanceformat.com",
        "effectivegatecpm.com",
        "profitablegate",
        "juicyads.com",
        "trafficjunky",
        "hilltopads",
        "clickadu",
        "monetag",
        "tsyndicate.com",
        "adtng.com",
        "a-ads.com",
        "mgid.com",
        "acscdn.com",
        "onclickperformance",
        "onclickalgo",
    ];
    BLOCKED_SUBSTRINGS.iter().any(|pat| full.contains(pat))
}

fn is_allowed_popup_url(url: &tauri::Url) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let allowed_hosts = [
        "accounts.google.com",
        "accounts.spotify.com",
        "login.live.com",
        "login.microsoftonline.com",
        "appleid.apple.com",
        "id.twitch.tv",
        "passport.bilibili.com",
    ];
    if allowed_hosts
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{}", d)))
    {
        return true;
    }
    let path = url.path().to_ascii_lowercase();
    path.contains("oauth") || path.contains("signin") || path.contains("login")
}

fn layout_webviews(window: &tauri::Window, logical_width: f64, logical_height: f64) {
    let expanded = TOOLBAR_EXPANDED.load(Ordering::Relaxed);
    let toolbar_height = if expanded {
        logical_height.max(TOOLBAR_HEIGHT)
    } else {
        TOOLBAR_HEIGHT
    };
    let content_height = (logical_height - TOOLBAR_HEIGHT).max(0.0);

    if let Some(content) = window.app_handle().get_webview("content") {
        let _ = content.set_position(LogicalPosition::new(0.0, TOOLBAR_HEIGHT));
        let _ = content.set_size(LogicalSize::new(logical_width, content_height));
        if expanded {
            let _ = content.hide();
        } else {
            let _ = content.show();
        }
    }
    if let Some(toolbar) = window.app_handle().get_webview("toolbar") {
        let _ = toolbar.set_position(LogicalPosition::new(0.0, 0.0));
        let _ = toolbar.set_size(LogicalSize::new(logical_width, toolbar_height));
        if expanded {
            let _ = toolbar.set_focus();
        }
    }
}

fn build_tray_menu(app: &tauri::AppHandle, sites: &[SiteEntry]) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    for site in sites {
        let item = MenuItem::with_id(
            app,
            format!("site:{}", site.id),
            &site.name,
            true,
            None::<&str>,
        )?;
        menu.append(&item)?;
    }
    let sep1 = PredefinedMenuItem::separator(app)?;
    let aot = MenuItem::with_id(app, "view_aot", "Toggle Always on Top", true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Show / Hide", true, None::<&str>)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;

    menu.append(&sep1)?;
    menu.append(&aot)?;
    menu.append(&toggle)?;
    menu.append(&sep2)?;
    menu.append(&quit)?;
    Ok(menu)
}

fn refresh_tray_menu(app: &tauri::AppHandle, sites: &[SiteEntry]) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        if let Ok(menu) = build_tray_menu(app, sites) {
            let _ = tray.set_menu(Some(menu));
        }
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

#[cfg(target_os = "linux")]
fn get_linux_pss_bytes(pid: u32) -> Option<u64> {
    let content = fs::read_to_string(format!("/proc/{}/smaps_rollup", pid)).ok()?;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("Pss:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

#[tauri::command]
fn get_ram_mb(state: tauri::State<'_, AppConfig>) -> u64 {
    let mut sys = state.sys.lock().unwrap();
    #[cfg(target_os = "windows")]
    let refresh_kind = ProcessRefreshKind::nothing();
    #[cfg(not(target_os = "windows"))]
    let refresh_kind = ProcessRefreshKind::nothing().with_memory();

    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind);

    let root_pid = Pid::from_u32(std::process::id());
    let mut tree: HashSet<Pid> = HashSet::new();
    tree.insert(root_pid);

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
            #[cfg(target_os = "linux")]
            {
                get_linux_pss_bytes(pid.as_u32())
                    .unwrap_or_else(|| sys.process(*pid).map(|p| p.memory()).unwrap_or(0))
            }
            #[cfg(all(not(target_os = "windows"), not(target_os = "linux")))]
            {
                sys.process(*pid).map(|p| p.memory()).unwrap_or(0)
            }
        })
        .sum();

    (total_bytes + 524_288) / 1_048_576
}

#[tauri::command]
fn get_settings(state: tauri::State<'_, AppConfig>) -> (bool, String, bool) {
    let cfg = state.config.lock().unwrap();
    let restart_needed = cfg.dns != state.startup_dns;
    (cfg.adblock, cfg.dns.clone(), restart_needed)
}

#[tauri::command]
fn get_sites(state: tauri::State<'_, AppConfig>) -> (Vec<SiteEntry>, String) {
    let cfg = state.config.lock().unwrap();
    (cfg.sites.clone(), cfg.active_site_id.clone())
}

#[tauri::command]
fn save_sites(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppConfig>,
    sites: Vec<SiteEntry>,
) -> (Vec<SiteEntry>, String) {
    let mut normalized: Vec<SiteEntry> = sites
        .into_iter()
        .filter(|s| !s.url.trim().is_empty())
        .map(|mut s| {
            s.url = normalize_url(&s.url);
            if s.name.trim().is_empty() {
                s.name = s.url.clone();
            } else {
                s.name = s.name.trim().to_string();
            }
            s
        })
        .collect();

    if normalized.is_empty() {
        normalized = default_sites();
    }

    let (active_id, active_site_changed, active_adblock) = {
        let mut cfg = state.config.lock().unwrap();
        let prev_active = cfg.active_site_id.clone();
        cfg.sites = normalized.clone();
        let still_exists = cfg.sites.iter().find(|s| s.id == prev_active).cloned();
        let (next_active, changed, adblock) = match still_exists {
            Some(s) => (s.id, false, s.adblock),
            None => (cfg.sites[0].id.clone(), true, cfg.sites[0].adblock),
        };
        cfg.active_site_id = next_active.clone();
        save_config(&state.config_path, &cfg);
        (next_active, changed, adblock)
    };

    ACTIVE_SITE_ADBLOCK.store(active_adblock, Ordering::Relaxed);
    sync_content_adblock(&app);
    refresh_tray_menu(&app, &normalized);

    if active_site_changed {
        if let Some(site) = normalized.iter().find(|s| s.id == active_id) {
            if let Some(content) = app.get_webview("content") {
                if let Ok(url) = normalize_url(&site.url).parse() {
                    let _ = content.navigate(url);
                }
            }
            if let Some(window) = app.get_window("main") {
                let _ = window.set_title(&format!("Medlight — {}", site.name));
            }
        }
    }

    if let Some(toolbar) = app.get_webview("toolbar") {
        let _ = toolbar.eval("window.refreshSites && window.refreshSites()");
    }

    (normalized, active_id)
}

#[tauri::command]
async fn open_manager(app: tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("manager") {
        let _ = win.close();
        return;
    }

    let _ = WebviewWindowBuilder::new(&app, "manager", WebviewUrl::App("index.html".into()))
        .title("Manage Websites")
        .inner_size(460.0, 520.0)
        .resizable(false)
        .decorations(cfg!(target_os = "linux"))
        .always_on_top(true)
        .focused(true)
        .skip_taskbar(true)
        .center()
        .background_color(Color(23, 23, 28, 255))
        .initialization_script("window.__MEDLIGHT_MANAGER__ = true;")
        .build();
}

#[tauri::command]
fn close_manager(app: tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("manager") {
        let _ = win.close();
    }
}

#[tauri::command]
fn switch_site(app: tauri::AppHandle, id: String) {
    switch_to_site(&app, &id);
}

#[tauri::command]
fn set_toolbar_expanded(app: tauri::AppHandle, expanded: bool) {
    TOOLBAR_EXPANDED.store(expanded, Ordering::Relaxed);
    if let Some(window) = app.get_window("main") {
        let scale = window.scale_factor().unwrap_or(1.0);
        if let Ok(size) = window.inner_size() {
            let logical = size.to_logical::<f64>(scale);
            layout_webviews(&window, logical.width, logical.height);
        }
    }
}

#[tauri::command]
fn toggle_adblock(app: tauri::AppHandle, state: tauri::State<'_, AppConfig>) -> bool {
    let next = !ADBLOCK_ENABLED.load(Ordering::Relaxed);
    ADBLOCK_ENABLED.store(next, Ordering::Relaxed);
    {
        let mut cfg = state.config.lock().unwrap();
        cfg.adblock = next;
        save_config(&state.config_path, &cfg);
    }
    sync_content_adblock(&app);
    next
}

#[tauri::command]
fn cycle_dns(state: tauri::State<'_, AppConfig>) -> (String, bool) {
    let mut cfg = state.config.lock().unwrap();
    let next = match cfg.dns.as_str() {
        "cloudflare" => "adguard",
        "adguard" => "system",
        _ => "cloudflare",
    };
    cfg.dns = next.to_string();
    save_config(&state.config_path, &cfg);
    #[cfg(target_os = "windows")]
    apply_webview2_doh_local_state(&state.eb_webview_dir, &cfg.dns);
    let restart_needed = cfg.dns != state.startup_dns;
    (cfg.dns.clone(), restart_needed)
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
    if let Some(site_id) = id.strip_prefix("site:") {
        switch_to_site(app, site_id);
        return;
    }
    match id {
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
            get_sites,
            save_sites,
            open_manager,
            close_manager,
            switch_site,
            set_toolbar_expanded,
            toggle_adblock,
            cycle_dns,
            nav_back,
            nav_forward,
            nav_reload,
            toggle_aot,
        ])
        .setup(|app| {
            let config_dir = app
                .path()
                .app_config_dir()
                .unwrap_or_else(|_| PathBuf::from("."));
            let cfg = load_config(&config_dir);
            let config_path = config_dir.join("config.json");

            ADBLOCK_ENABLED.store(cfg.adblock, Ordering::Relaxed);
            let active_site = cfg
                .sites
                .iter()
                .find(|s| s.id == cfg.active_site_id)
                .cloned()
                .unwrap_or_else(|| cfg.sites[0].clone());
            ACTIVE_SITE_ADBLOCK.store(active_site.adblock, Ordering::Relaxed);

            #[cfg(target_os = "windows")]
            let eb_webview_dir = {
                let dir = app
                    .path()
                    .app_local_data_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join("EBWebView");
                apply_webview2_doh_local_state(&dir, &cfg.dns);
                apply_browser_args();
                dir
            };

            #[cfg(target_os = "linux")]
            apply_linux_webkit_tuning();

            let startup_dns = cfg.dns.clone();
            let initial_sites = cfg.sites.clone();

            app.manage(AppConfig {
                config: Mutex::new(cfg),
                startup_dns,
                config_path,
                #[cfg(target_os = "windows")]
                eb_webview_dir,
                sys: Mutex::new(System::new()),
            });

            let url = normalize_url(&active_site.url)
                .parse()
                .expect("valid default URL");

            let initial_width = 1280.0;
            let initial_height = 800.0;

            let dark_bg = Color(15, 15, 18, 255);

            let window = WindowBuilder::new(app, "main")
                .title(format!("Medlight — {}", active_site.name))
                .inner_size(initial_width, initial_height)
                .min_inner_size(760.0, 560.0)
                .background_color(dark_bg)
                .center()
                .build()?;

            let scale = window.scale_factor().unwrap_or(1.0);
            let current_size = window
                .inner_size()
                .map(|s| s.to_logical::<f64>(scale))
                .unwrap_or_else(|_| LogicalSize::new(initial_width, initial_height));

            #[cfg(target_os = "windows")]
            const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
            #[cfg(target_os = "macos")]
            const DESKTOP_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
            #[cfg(target_os = "linux")]
            const DESKTOP_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

            // Add content webview first with dark background to prevent white flash
            let app_handle_for_load = app.handle().clone();
            let content_builder = WebviewBuilder::new("content", WebviewUrl::External(url))
                .user_agent(DESKTOP_UA)
                .background_color(dark_bg)
                .on_navigation(|url| !(effective_adblock() && is_ad_navigation_url(url)))
                .on_new_window(|url, _features| {
                    if effective_adblock() && !is_allowed_popup_url(&url) {
                        tauri::webview::NewWindowResponse::Deny
                    } else {
                        tauri::webview::NewWindowResponse::Allow
                    }
                })
                .initialization_script_for_all_frames(ADBLOCK_INIT_SCRIPT)
                .on_page_load(move |webview, payload| {
                    let enabled = effective_adblock();
                    let _ = webview.eval(format!(
                        "window.__medlightSetAdblock && window.__medlightSetAdblock({})",
                        enabled
                    ));
                    if let Some(toolbar) = app_handle_for_load.get_webview("toolbar") {
                        match payload.event() {
                            PageLoadEvent::Started => {
                                let _ = toolbar.eval(
                                    "window.startPageTransition && window.startPageTransition()",
                                );
                            }
                            PageLoadEvent::Finished => {
                                let _ = toolbar.eval(
                                    "window.finishPageTransition && window.finishPageTransition()",
                                );
                            }
                        }
                    }
                });

            window.add_child(
                content_builder,
                LogicalPosition::new(0.0, TOOLBAR_HEIGHT),
                LogicalSize::new(
                    current_size.width,
                    (current_size.height - TOOLBAR_HEIGHT).max(0.0),
                ),
            )?;

            let toolbar_builder =
                WebviewBuilder::new("toolbar", WebviewUrl::App("index.html".into()))
                    .background_color(dark_bg);
            window.add_child(
                toolbar_builder,
                LogicalPosition::new(0.0, 0.0),
                LogicalSize::new(current_size.width, TOOLBAR_HEIGHT),
            )?;

            // System Tray Menu
            let tray_menu = build_tray_menu(app.handle(), &initial_sites)?;
            let mut tray_builder = TrayIconBuilder::with_id(TRAY_ID)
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
                    api.prevent_close();
                    let _ = window.hide();
                }
                _ => {}
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
