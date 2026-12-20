#[cfg(target_os = "windows")]
use windows::Win32::UI::Shell::ShellExecuteW;
#[cfg(target_os = "windows")]
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
#[cfg(target_os = "windows")]
use windows_core::{PCWSTR, w};

const ALLOWED_DOMAINS: &[&str] = &["youtube.com", "google.com"];

fn extract_host(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;

    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() {
        return None;
    }

    // Strip optional userinfo (user:pass@host)
    let host_port = authority.rsplit('@').next()?;

    // Handle IPv6 literals or host:port
    let host = if host_port.starts_with('[') {
        host_port.split(']').next()?.trim_start_matches('[')
    } else {
        host_port.split(':').next()?
    };

    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

fn host_matches_domain(host: &str, domain: &str) -> bool {
    if host.eq_ignore_ascii_case(domain) {
        return true;
    }
    if host.len() > domain.len() + 1 {
        let prefix_len = host.len() - domain.len();
        let (prefix, suffix) = host.split_at(prefix_len);
        return suffix.eq_ignore_ascii_case(domain) && prefix.ends_with('.');
    }
    false
}

pub fn is_allowed_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return true;
    }

    let Some(host) = extract_host(trimmed) else {
        return false;
    };

    ALLOWED_DOMAINS
        .iter()
        .any(|domain| host_matches_domain(host, domain))
}

pub fn open_external(url: &str) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return;
    }

    #[cfg(target_os = "windows")]
    {
        let wide: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_allowed_url;

    #[test]
    fn allows_youtube_and_google_hosts() {
        let allowed = [
            "https://music.youtube.com/",
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=123",
            "https://youtube.com/",
            "https://consent.youtube.com/m?continue=https://music.youtube.com",
            "https://accounts.google.com/ServiceLogin?service=youtube",
            "https://consent.google.com/",
            "https://myaccount.google.com/security",
            "https://google.com/",
            "https://music.youtube.com:443/library",
            "about:blank",
            "ABOUT:BLANK",
        ];

        for url in allowed {
            assert!(is_allowed_url(url), "expected allowed: {url}");
        }
    }

    #[test]
    fn blocks_external_and_spoofed_urls() {
        let blocked = [
            "https://example.com/",
            "https://evil-youtube.com/watch",
            "https://youtube.com.evil.com/",
            "https://accounts.google.com.phishing.net/",
            "https://notgoogle.com/",
            "https://github.com/tauri-apps/wry",
            "javascript:alert(1)",
            "file:///C:/Windows/win.ini",
            "data:text/html,<h1>hi</h1>",
            "",
        ];

        for url in blocked {
            assert!(!is_allowed_url(url), "expected blocked: {url}");
        }
    }
}
