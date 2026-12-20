use webview2_com::{
    Microsoft::Web::WebView2::Win32::{COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, ICoreWebView2_2},
    WebResourceRequestedEventHandler, take_pwstr,
};
use windows::core::{HSTRING, Interface, PWSTR, w};
use wry::{WebView, WebViewExtWindows};

/// Curated ad/telemetry URL patterns blocked at the WebView2 network layer.
///
/// Each pattern is registered individually via `AddWebResourceRequestedFilter`
/// (never `*`) so normal traffic never crosses the IPC boundary.
pub const BLOCKED_PATTERNS: &[&str] = &[
    "*://*.doubleclick.net/*",
    "*://*.googlesyndication.com/*",
    "*://*.googleadservices.com/*",
    "*://*.google-analytics.com/*",
    "*://*.googletagmanager.com/*",
    "*://*.googletagservices.com/*",
    "*://*.youtube.com/pagead/*",
    "*://*.youtube.com/api/stats/ads*",
    "*://*.youtube.com/ptracking*",
    "*://*.youtube.com/get_midroll_*",
    "*://music.youtube.com/youtubei/v1/log_event*",
];

/// Returns `true` if `url` matches any pattern in [`BLOCKED_PATTERNS`].
///
/// Matches scheme, host, and path+query segments independently so wildcards
/// in the host segment never bleed into query strings or paths.
pub fn is_blocked(url: &str) -> bool {
    let Some((scheme, host, path)) = split_url(url) else {
        return false;
    };

    BLOCKED_PATTERNS.iter().any(|pattern| {
        let Some((pat_scheme, pat_host, pat_path)) = split_url(pattern) else {
            return false;
        };
        wildcard_match_ascii_ci(pat_scheme, scheme)
            && wildcard_match_ascii_ci(pat_host, host)
            && wildcard_match_ascii_ci(pat_path, path)
    })
}

/// Installs the WebView2 `WebResourceRequested` network blocker on `webview`.
///
/// Registers each pattern in [`BLOCKED_PATTERNS`] individually and responds
/// to matched requests with an empty HTTP `204 No Content`.
pub fn install(webview: &WebView) -> Result<(), String> {
    unsafe {
        let controller = webview.controller();
        let core_webview = controller
            .CoreWebView2()
            .map_err(|e| format!("failed to get ICoreWebView2: {e}"))?;

        let webview2_2: ICoreWebView2_2 = core_webview
            .cast()
            .map_err(|e| format!("failed to cast to ICoreWebView2_2: {e}"))?;
        let env = webview2_2
            .Environment()
            .map_err(|e| format!("failed to get ICoreWebView2Environment: {e}"))?;

        for &pattern in BLOCKED_PATTERNS {
            let filter = HSTRING::from(pattern);
            core_webview
                .AddWebResourceRequestedFilter(&filter, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
                .map_err(|e| format!("failed to add filter '{pattern}': {e}"))?;
        }

        let mut token: i64 = 0;
        core_webview
            .add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };

                    let request = args.Request()?;
                    let mut uri_ptr = PWSTR::null();
                    request.Uri(&mut uri_ptr)?;
                    let uri = take_pwstr(uri_ptr);

                    if is_blocked(&uri) {
                        let response =
                            env.CreateWebResourceResponse(None, 204, w!("No Content"), w!(""))?;
                        args.SetResponse(&response)?;
                    }

                    Ok(())
                })),
                &mut token,
            )
            .map_err(|e| format!("failed to register WebResourceRequested handler: {e}"))?;
    }

    Ok(())
}

/// Splits a URL or pattern into `(scheme, host, path_and_query)`.
///
/// Strips any `:port` suffix from `host` and keeps the leading `/` on `path`.
fn split_url(input: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = input.split_once("://")?;
    if scheme.is_empty() || scheme.contains(['/', '?', '#']) {
        return None;
    }

    let path_start = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..path_start];
    let path = &rest[path_start..];
    if authority.is_empty() {
        return None;
    }

    let host = authority.split(':').next().unwrap_or(authority);
    if host.is_empty() {
        return None;
    }

    Some((scheme, host, path))
}

/// Iterative ASCII case-insensitive `*` wildcard matcher (zero allocations).
fn wildcard_match_ascii_ci(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if pi < p.len() && p[pi].eq_ignore_ascii_case(&t[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }

    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_never_use_catch_all_wildcard() {
        assert_eq!(BLOCKED_PATTERNS.len(), 11);
        for &pattern in BLOCKED_PATTERNS {
            assert_ne!(pattern, "*");
            assert_ne!(pattern, "*://*");
            assert_ne!(pattern, "*://*/*");
        }
    }

    #[test]
    fn blocks_all_ad_and_tracker_patterns() {
        let blocked_urls = [
            "https://ad.doubleclick.net/ddm/activity/src=123",
            "https://stats.g.doubleclick.net/r/collect?v=1",
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            "https://www.googleadservices.com/pagead/conversion/123/",
            "https://www.google-analytics.com/g/collect?v=2",
            "http://www.google-analytics.com/collect",
            "https://www.googletagmanager.com/gtag/js?id=G-12345",
            "https://www.googletagservices.com/tag/js/gpt.js",
            "https://www.youtube.com/pagead/adview?ai=abc",
            "https://music.youtube.com/pagead/interaction/?ai=xyz",
            "https://music.youtube.com/api/stats/ads?cpn=abc123",
            "https://www.youtube.com/ptracking?html5=1&video_id=xyz",
            "https://music.youtube.com/get_midroll_info?v=abc",
            "https://music.youtube.com/youtubei/v1/log_event?alt=json",
            "HTTPS://AD.DOUBLECLICK.NET/pagead/ads",
        ];

        for url in blocked_urls {
            assert!(is_blocked(url), "expected URL to be blocked: {url}");
        }
    }

    #[test]
    fn allows_essential_youtube_music_and_google_urls() {
        let allowed_urls = [
            "https://rr1---sn-abc123.googlevideo.com/videoplayback?expire=1700000000",
            "https://music.youtube.com/youtubei/v1/player?prettyPrint=false",
            "https://music.youtube.com/youtubei/v1/next?prettyPrint=false",
            "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false",
            "https://music.youtube.com/youtubei/v1/search?prettyPrint=false",
            "https://music.youtube.com/youtubei/v1/music/get_queue?prettyPrint=false",
            "https://accounts.google.com/ServiceLogin?service=youtube",
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg",
            "https://yt3.ggpht.com/ytc/avatar=s60-c-k-c0x00ffffff-no-rj",
            "https://music.youtube.com/",
            "https://music.youtube.com/api/stats/playback?cpn=abc123",
            "https://music.youtube.com/youtubei/v1/search?q=https://ad.doubleclick.net/foo",
            "https://notdoubleclick.net/ad",
            "https://doubleclick.net.example.com/ad",
            "about:blank",
            "",
        ];

        for url in allowed_urls {
            assert!(!is_blocked(url), "expected URL NOT to be blocked: {url}");
        }
    }
}
