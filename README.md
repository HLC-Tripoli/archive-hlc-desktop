# Archive-HLC Desktop (Rust)

Windows desktop application for **هاتف ليبيا - الأرشيف الإلكتروني** (`archive-hlc`).

## Features (Phase 1 — Windows 10 & 11)
- Small online installer (WebView2 bootstrapper, ~5–10 MB).
- Opens `archive-hlc` directly in its own desktop window (defaults to **Dev** for pilot testing; switchable to **Production** from the system tray icon).
- **Built-in direct WIA scanning** (HP, Canon, Epson, Brother USB & network scanners — flatbed and ADF feeder, JPEG/BMP fallback, zero `.bat` scripts).
- Multi-page JPEG-to-PDF builder in pure Rust (`crates/scanner-core/src/pdf.rs`).
- Local **offline scan queue** (`crates/scanner-core/src/queue.rs`) stored in per-user AppData.
- System tray icon, **Start with Windows** toggle, single-instance guard, and native Windows notifications.

## Repository Structure
- `crates/scanner-core/` — Shared Rust scanning engine, PDF builder, and offline queue (reusable for future Phase 2 Windows 7/8 tray helper).
- `apps/desktop-win10/` — Tauri v2 desktop app for Windows 10 & 11.
- `.github/workflows/build-windows.yml` — Runs `scanner-core` tests on Linux and builds the NSIS installer on `windows-latest`.

## Building
Push to `main` (or tag `v0.1.0`) to build `Archive-HLC_0.1.0_x64-setup.exe` automatically via GitHub Actions and download it from the **Actions → Artifacts** (or **Releases** on tags).
