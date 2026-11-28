//! Screen recording for the programs in Pult's sessions.
//!
//! Sessions run as Pult's children, so macOS checks Pult for screen recording (screenshots, screen sharing from a
//! session). macOS 27 does not put a program in Settings → Privacy → Screen & System Audio Recording by itself any
//! more: asking only shows its notice and refuses (checked 28.11 with a minimal signed app). The person adds Pult with
//! "+" or by dragging it into the list — once: the grant follows the bundle identifier and the signing team, so
//! updates keep it. Settings → General says whether it is granted and opens the right page, with Pult shown in Finder.

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

/// Pult may record the screen.
pub fn screen_capture_allowed() -> bool {
    // SAFETY: takes nothing, only answers whether access is granted; never shows anything.
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Open Settings on Screen & System Audio Recording and show Pult in Finder, to drag into the list.
pub fn open_screen_capture_settings() {
    let _ = std::process::Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        .status();
    if let Some(bundle) = own_bundle() {
        let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(bundle).status();
    }
}

/// The `.app` Pult runs from, if it runs from one.
fn own_bundle() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().find(|path| path.extension().is_some_and(|ext| ext == "app")).map(std::path::Path::to_path_buf)
}
