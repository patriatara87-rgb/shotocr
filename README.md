# ShotOCR

A lightweight Windows screenshot tool (LightShot-style) with **OCR + Indonesian translation** built in.

- Tiny native app (~4.5 MB exe) written in **Rust + Win32 API** (no Electron, no Python runtime).
- Press **PrtSc** anywhere → select a region → the image is **automatically copied to the clipboard**.
- Click **OCR + Terjemah** → text is extracted and translated to Indonesian, shown in two boxes with copy buttons.
- Save button saves PNG to `Pictures\Screenshots`.
- Tray icon with *Ambil Screenshot* and *Keluar*; dark UI with dark title bar.

## AI backend (no API key)

OCR + translation uses **OpenCode Free** models directly (`opencode.ai`), tried in order:

1. `muse-ember-1.1-free` (Ember) — default, ~2–4 s per screenshot
2. `deepseek-v4.1-flash-free`
3. `glm-5.3-flash-free`

No account, no API key, no server required. If OpenCode rejects the free request, the app reports the error.

## Installation (Windows x64)

1. Download **`ShotOCR_Setup.exe`** from the [latest release](https://github.com/patriatara87-rgb/shotocr/releases/latest).
2. Run the installer (no admin needed — installs per-user to `%LOCALAPPDATA%\Programs\ShotOCR`).
   If Windows SmartScreen warns that the app is unsigned, click **More info → Run anyway**.
3. Choose Desktop shortcut / Start Menu / autostart options, then finish. ShotOCR starts in the tray.

Uninstall via Windows Settings → Apps, or run the uninstaller in the install folder.

## Usage

1. Run `ShotOCR.exe` (tray icon appears).
2. Press **PrtSc** → drag a rectangle over the text you want. The crop goes straight to the clipboard.
3. In the small window click **OCR + Terjemah**. Result window shows *OCR (teks asli)* and *Terjemahan (Bahasa Indonesia)*, each with a Copy button.
4. **Simpan** saves PNG; **Tutup** or `Esc` closes. Shortcuts: `Ctrl+S` save, `Ctrl+D` OCR.

> If PrtSc does not react while an elevated (administrator) window is focused, run ShotOCR as administrator.

## Build from source

Requirements: Windows x64, [rustup](https://rustup.rs) with the `x86_64-pc-windows-gnu` toolchain, MinGW-w64 (gcc/g++), CMake, NASM, and libclang (e.g. `pip install libclang`). BoringSSL is compiled by `btls-sys` during the build.

```bash
# inside rust/
cargo build --release
```

Environment variables used by the BoringSSL build (example values):

```
CMAKE_TOOLCHAIN_FILE=<your mingw toolchain .cmake file>
BORING_BSSL_SOURCE_PATH=<path to a patched BoringSSL copy>   # optional; only needed for MinGW builds
BORING_BSSL_ASSUME_PATCHED=1
LIBCLANG_PATH=<folder containing libclang.dll>
BINDGEN_EXTRA_CLANG_ARGS=--target=x86_64-w64-windows-gnu -isystem <mingw gcc include> -isystem <mingw include>
```

The resulting `rust/target/release/shotocr.exe` depends on three MinGW runtime DLLs
(`libstdc++-6.dll`, `libgcc_s_seh-1.dll`, `libwinpthread-1.dll`) — ship them next to the exe.

Installer (optional): place the exe + DLLs in `dist/` and compile `installer.iss` with Inno Setup (`ISCC.exe installer.iss`).

## Notes & disclaimer

This is a personal hobby project and is not affiliated with or endorsed by OpenCode.
It talks to OpenCode's public free-tier endpoint using the same client shape as the official
OpenCode client; that may conflict with OpenCode's terms of service and the endpoint can
change or be restricted at any time. Use at your own discretion.

## License

MIT — see [LICENSE](LICENSE).
