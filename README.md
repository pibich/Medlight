# Medlight

**Medlight** adalah aplikasi desktop media browser yang sangat ringan untuk Windows, dirancang untuk mengakses berbagai layanan streaming musik dan video dalam satu jendela dengan konsumsi RAM yang minimal.

## Fitur Utama

- **Multi-Platform Bookmarks Bar:** Akses cepat satu klik untuk **Spotify**, **YouTube**, **YouTube Music**, **Twitch**, **Bilibili**, dan **Bstation**.
- **Browser-Style Top Bar:** Dilengkapi tombol navigasi (*Back*, *Forward*, *Reload*) dan indikator layanan aktif.
- **Built-in AdBlock:** Pemblokir iklan ringan yang dapat di-toggle langsung dari top bar (memblokir request iklan/tracker, menyembunyikan slot iklan, dan auto-skip iklan video YouTube).
- **DNS-over-HTTPS (DoH):** Pilihan DNS bawaan (**Cloudflare `1.1.1.1`**, **AdGuard DNS**, atau **System Default**) langsung di level WebView2 tanpa perlu hak akses Administrator.
- **Live RAM Monitor:** Menampilkan pemakaian RAM aktual (*Private Working Set* untuk Medlight + seluruh child process WebView2) langsung di top bar.
- **Always on Top (Pin) & System Tray:** Jendela dapat disematkan di atas aplikasi lain dan diminimize ke System Tray saat ditutup.
- **Single Instance & Window State:** Mencegah aplikasi terbuka ganda dan mengingat posisi/ukuran jendela terakhir.

## Tech Stack

- **Core / Backend:** [Rust](https://www.rust-lang.org/)
- **Desktop Framework:** [Tauri v2](https://v2.tauri.app/) (Multi-Webview, System Tray, `tauri-plugin-single-instance`, `tauri-plugin-window-state`)
- **Rendering Engine:** Microsoft Edge WebView2 (Chromium)
- **Frontend Toolbar:** Vanilla HTML, CSS, & JavaScript (zero bundler, zero external frontend dependencies)
- **System Monitoring:** `sysinfo` + Windows `K32GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX2`)
- **Installer:** NSIS (Windows x64 `.exe`)

## Instalasi

1. Unduh file installer terbaru (`Medlight_0.3.1_x64-setup.exe` untuk Windows, `.deb`/`.AppImage` untuk Linux, atau `.dmg` untuk macOS) dari halaman [Releases](https://github.com/pibich/Medlight/releases).
2. Jalankan installer dan ikuti petunjuk instalasi.

## Build dari Source

Pastikan [Rust](https://rustup.rs/) dan [Node.js](https://nodejs.org/) sudah terpasang di Windows:

```powershell
# Build binary release
cargo build --release

# Build installer Windows (.exe NSIS)
npx @tauri-apps/cli@2 build --bundles nsis
```

---

Dibuat oleh **PIBI OpenSource** · Copyright © 2026 PIBI OpenSource
