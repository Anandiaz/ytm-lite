use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
    Microsoft::Web::WebView2::Win32::ICoreWebView2DevToolsProtocolEventReceiver, take_pwstr,
};
use windows::core::{PWSTR, w};
use wry::{WebView, WebViewExtWindows};

const UPDATE_INTERVAL: Duration = Duration::from_millis(1000);

/// Keeps the WebView2 DevTools event receiver alive for the app lifetime.
pub struct NetStatsGuard {
    _receiver: ICoreWebView2DevToolsProtocolEventReceiver,
}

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

/// Parses `"encodedDataLength"` from a CDP `Network.loadingFinished` JSON payload
/// without pulling in a full JSON parser dependency.
pub fn parse_encoded_data_length(json: &str) -> Option<u64> {
    let key = "\"encodedDataLength\"";
    let start = json.find(key)? + key.len();
    let rest = json[start..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();

    let end = rest
        .find(|c: char| !matches!(c, '0'..='9' | '.' | '-' | '+' | 'e' | 'E'))
        .unwrap_or(rest.len());
    let num_str = &rest[..end];
    if num_str.is_empty() {
        return None;
    }

    let val: f64 = num_str.parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    Some(val.round() as u64)
}

/// Tracks total over-the-wire bytes received via CDP `Network.loadingFinished`
/// (`encodedDataLength`) with zero response body buffering.
///
/// Counts streaming audio/video chunks (HTTP/2, HTTP/3, chunked, SABR) that
/// omit `Content-Length`, skips disk/memory cache hits (`0`), and starts at
/// `0` on every launch so it resets automatically on Quit or reboot.
pub fn install<F>(webview: &WebView, on_update: F) -> Result<NetStatsGuard, String>
where
    F: Fn(u64) + Send + 'static,
{
    let total_bytes = Arc::new(AtomicU64::new(0));
    let last_emit = Arc::new(Mutex::new(None::<Instant>));

    let receiver = unsafe {
        let controller = webview.controller();
        let core_webview = controller
            .CoreWebView2()
            .map_err(|e| format!("failed to get ICoreWebView2: {e}"))?;

        let receiver = core_webview
            .GetDevToolsProtocolEventReceiver(w!("Network.loadingFinished"))
            .map_err(|e| format!("failed to get Network.loadingFinished receiver: {e}"))?;

        let mut token: i64 = 0;
        receiver
            .add_DevToolsProtocolEventReceived(
                &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };

                    let mut json_ptr = PWSTR::null();
                    if args.ParameterObjectAsJson(&mut json_ptr).is_err() {
                        return Ok(());
                    }
                    let json = take_pwstr(json_ptr);
                    let Some(len) = parse_encoded_data_length(&json) else {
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
            .map_err(|e| format!("failed to subscribe to Network.loadingFinished: {e}"))?;

        // Enable Network domain with zero body/post buffering to keep RAM minimal.
        core_webview
            .CallDevToolsProtocolMethod(
                w!("Network.enable"),
                w!("{\"maxTotalBufferSize\":0,\"maxResourceBufferSize\":0,\"maxPostDataSize\":0}"),
                &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(()))),
            )
            .map_err(|e| format!("failed to call CDP Network.enable: {e}"))?;

        receiver
    };

    Ok(NetStatsGuard {
        _receiver: receiver,
    })
}

#[cfg(test)]
mod tests {
    use super::{format_bytes, parse_encoded_data_length};

    #[test]
    fn formats_bytes_across_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024 + 768 * 1024), "3.75 MB");
        assert_eq!(format_bytes(1024 * 1024 * 1024 + 256 * 1024 * 1024), "1.25 GB");
    }

    #[test]
    fn parses_cdp_encoded_data_length() {
        assert_eq!(
            parse_encoded_data_length(
                r#"{"requestId":"1.2","timestamp":123.4,"encodedDataLength":1048576}"#
            ),
            Some(1048576)
        );
        assert_eq!(
            parse_encoded_data_length(r#"{"encodedDataLength": 1234.6, "requestId":"9"}"#),
            Some(1235)
        );
        assert_eq!(parse_encoded_data_length(r#"{"encodedDataLength":0}"#), Some(0));
        assert_eq!(parse_encoded_data_length(r#"{"requestId":"1"}"#), None);
        assert_eq!(parse_encoded_data_length(r#"{"encodedDataLength":-5}"#), None);
        assert_eq!(parse_encoded_data_length(r#"{"encodedDataLength":"bad"}"#), None);
    }
}
