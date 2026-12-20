#[cfg(target_os = "windows")]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL, ICoreWebView2_19,
};
#[cfg(target_os = "windows")]
use windows_core::Interface;
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

#[cfg(target_os = "windows")]
fn set_level(webview: &wry::WebView, level: COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL) {
    let controller = webview.controller();
    let Ok(core) = (unsafe { controller.CoreWebView2() }) else {
        return;
    };
    let Ok(wv19) = core.cast::<ICoreWebView2_19>() else {
        return;
    };
    let _ = unsafe { wv19.SetMemoryUsageTargetLevel(level) };
}

pub fn set_low(webview: &wry::WebView) {
    #[cfg(target_os = "windows")]
    set_level(webview, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
    #[cfg(not(target_os = "windows"))]
    let _ = webview;
}

pub fn set_normal(webview: &wry::WebView) {
    #[cfg(target_os = "windows")]
    set_level(webview, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
    #[cfg(not(target_os = "windows"))]
    let _ = webview;
}
