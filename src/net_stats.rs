use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use webview2_com::{
    Microsoft::Web::WebView2::Win32::ICoreWebView2_2, WebResourceResponseReceivedEventHandler,
    take_pwstr,
};
use windows::core::{Interface, PWSTR, w};
use wry::{WebView, WebViewExtWindows};

const UPDATE_INTERVAL: Duration = Duration::from_millis(1500);

/// Formats a byte count into a compact human-readable label.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / KIB)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / MIB)
    } else {
        format!("{:.2} GB", bytes as f64 / GIB)
    }
}

/// Tracks total HTTP `Content-Length` bytes received during the current session.
///
/// The counter starts at `0` on every launch and is never persisted, so it
/// resets automatically when the app quits or the PC shuts down.
pub fn install<F>(webview: &WebView, on_update: F) -> Result<(), String>
where
    F: Fn(u64) + Send + 'static,
{
    let total_bytes = Arc::new(AtomicU64::new(0));
    let last_emit = Arc::new(Mutex::new(None::<Instant>));

    unsafe {
        let controller = webview.controller();
        let core_webview = controller
            .CoreWebView2()
            .map_err(|e| format!("failed to get ICoreWebView2: {e}"))?;
        let webview2_2: ICoreWebView2_2 = core_webview
            .cast()
            .map_err(|e| format!("failed to cast to ICoreWebView2_2: {e}"))?;

        let mut token: i64 = 0;
        webview2_2
            .add_WebResourceResponseReceived(
                &WebResourceResponseReceivedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let Ok(response) = args.Response() else {
                        return Ok(());
                    };

                    let mut status: i32 = 0;
                    if response.StatusCode(&mut status).is_err() || status == 204 || status == 304 {
                        return Ok(());
                    }

                    let Ok(headers) = response.Headers() else {
                        return Ok(());
                    };

                    let mut val_ptr = PWSTR::null();
                    if headers
                        .GetHeader(w!("Content-Length"), &mut val_ptr)
                        .is_err()
                    {
                        return Ok(());
                    }

                    let val = take_pwstr(val_ptr);
                    let Ok(len) = val.trim().parse::<u64>() else {
                        return Ok(());
                    };
                    if len == 0 {
                        return Ok(());
                    }

                    let total = total_bytes.fetch_add(len, Ordering::Relaxed) + len;
                    let should_emit = if let Ok(mut guard) = last_emit.lock() {
                        let now = Instant::now();
                        match *guard {
                            None => {
                                *guard = Some(now);
                                true
                            }
                            Some(prev) if now.duration_since(prev) >= UPDATE_INTERVAL => {
                                *guard = Some(now);
                                true
                            }
                            _ => false,
                        }
                    } else {
                        false
                    };

                    if should_emit {
                        on_update(total);
                    }

                    Ok(())
                })),
                &mut token,
            )
            .map_err(|e| format!("failed to register WebResourceResponseReceived: {e}"))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::format_bytes;

    #[test]
    fn formats_bytes_across_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024 + 768 * 1024), "3.75 MB");
        assert_eq!(format_bytes(1024 * 1024 * 1024 + 256 * 1024 * 1024), "1.25 GB");
    }
}
