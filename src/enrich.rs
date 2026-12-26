//! Turning a raw beacon into dimensions, without cookies: user-agent →
//! device/browser/OS, referrer + UTM → source/channel, timezone or CDN
//! headers → place, and IP + UA + a daily salt → an anonymous visitor id.

use std::collections::HashMap;
use std::sync::LazyLock;

static TZ: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    include_str!("tzmap.txt").lines().filter_map(|l| l.split_once(' ')).collect()
});

pub fn country_from_tz(tz: &str) -> &'static str {
    TZ.get(tz).copied().unwrap_or("")
}

pub struct Ua {
    pub device: &'static str,
    pub browser: &'static str,
    pub os: &'static str,
    pub bot: bool,
}

pub fn parse_ua(ua: &str) -> Ua {
    let l = ua.to_ascii_lowercase();
    let has = |s: &str| l.contains(s);
    let bot = ua.is_empty() || ua.len() > 512 || BOT_MARKS.iter().any(|b| has(b));
    let os = if has("windows") {
        "Windows"
    } else if has("iphone") || has("ipad") || has("ipod") {
        "iOS"
    } else if has("android") {
        "Android"
    } else if has("cros") {
        "ChromeOS"
    } else if has("mac os x") || has("macintosh") {
        "macOS"
    } else if has("linux") {
        "Linux"
    } else {
        "Other"
    };
    let browser = if has("edg/") || has("edga/") || has("edgios/") {
        "Edge"
    } else if has("opr/") || has("opera") {
        "Opera"
    } else if has("samsungbrowser") {
        "Samsung Internet"
    } else if has("ucbrowser") {
        "UC Browser"
    } else if has("firefox") || has("fxios") {
        "Firefox"
    } else if has("fban") || has("fbav") || has("instagram") {
        "In-app (Meta)"
    } else if has("chrome") || has("crios") || has("chromium") {
        "Chrome"
    } else if has("safari") {
        "Safari"
    } else {
        "Other"
    };
    let device = if bot {
        "bot"
    } else if has("ipad") || has("tablet") || (has("android") && !has("mobile")) {
        "tablet"
    } else if has("mobi") || has("iphone") || has("ipod") || has("android") {
        "mobile"
    } else {
        "desktop"
    };
    Ua { device, browser, os, bot }
}

/// Substrings (lower case) of user agents that are not people: crawlers, link
/// previewers, uptime and performance probes, HTTP libraries, browser automation and
/// vulnerability scanners. A short local list, matched against the whole user agent;
/// nothing is looked up anywhere.
const BOT_MARKS: &[&str] = &[
    // crawlers and anything that calls itself one (googlebot, bingbot, gptbot, claudebot, ahrefsbot, …)
    "bot", "crawl", "spider", "slurp", "scrapy", "archiver", "fetcher", "feedfetcher", "google-inspectiontool", "googleother", "mediapartners-google", "apis-google", "bingpreview", "baiduspider",
    "semrush", "ahrefs", "dataprovider", "netcraft", "censys", "expanse", "zgrab", "masscan", "nmap", "nikto", "sqlmap", "wpscan", "nuclei", "anthropic-ai", "claude-web", "perplexity", "chatgpt-user", "oai-searchbot",
    "cohere-ai", "diffbot", "duckduckgo-favicons", "ia_archiver", "archive.org", "embedly", "vkshare", "w3c_validator", "validator.nu", "cloudflare-alwaysonline", "favicon",
    // link previews
    "facebookexternalhit", "facebookcatalog", "whatsapp/", "preview", "skypeuripreview", "slack-imgproxy", "iframely", "pinterest/0.",
    // uptime, synthetic and performance probes
    "headless", "lighthouse", "pagespeed", "gtmetrix", "ptst", "pingdom", "uptime", "monitor", "statuscake", "site24x7", "nagios", "zabbix", "datadog", "newrelic", "catchpoint", "checkly",
    "prerender",
    // browser automation
    "phantomjs", "puppeteer", "playwright", "selenium", "cypress", "webdriver", "electron-fetch",
    // HTTP libraries and command-line clients
    "curl/", "wget/", "python-", "python/", "aiohttp", "httpx", "go-http", "okhttp", "axios", "node-fetch", "undici", "node.js", "deno/", "bun/", "java/", "httpclient", "libwww", "lwp::", "ruby", "php/", "guzzle",
    "postman", "insomnia", "httpie", "restsharp", "dart/", "reqwest", "hyper/", "got (", "winhttp",
];

/// Referrer hosts that exist to show up in analytics reports (referrer spam). A beacon
/// "coming from" one of them — or a subdomain — is dropped. Local and deliberately short:
/// the long-running offenders; operators add their own under settings `ingest.blocked_referrers`.
const SPAM_REFERRERS: &[&str] = &[
    "semalt.com", "buttons-for-website.com", "buttons-for-your-website.com", "darodar.com", "ilovevitaly.com", "priceg.com", "blackhatworth.com", "hulfingtonpost.com", "best-seo-offer.com", "best-seo-solution.com",
    "social-buttons.com", "free-share-buttons.com", "free-social-buttons.com", "simple-share-buttons.com", "get-free-traffic-now.com", "buy-cheap-online.info", "event-tracking.com", "floating-share-buttons.com",
    "success-seo.com", "sharebutton.net", "traffic2money.com", "trafficmonetize.org", "trafficmonetizer.org", "webmonetizer.net", "4webmasters.org", "econom.co", "o-o-6-o-o.com", "humanorightswatch.org",
    "guardlink.org", "kambasoft.com", "savetubevideo.com", "srecorder.com", "seoanalyses.com", "rankings-analytics.com", "top1-seo-service.com", "videos-for-your-business.com", "rank-checker.online",
    "bot-traffic.icu", "bot-traffic.xyz", "trafficbot.life", "free-traffic.xyz", "seo-traffic.xyz", "100dollars-seo.com", "keywords-monitoring-success.com",
];

pub fn spam_referrer(host: &str) -> bool {
    !host.is_empty() && SPAM_REFERRERS.iter().any(|d| host == *d || (host.len() > d.len() && host.ends_with(d) && host.as_bytes()[host.len() - d.len() - 1] == b'.'))
}

pub struct Url {
    pub host: String,
    pub path: String,
    pub query: String,
}

pub fn parse_url(u: &str) -> Url {
    let rest = u.split_once("://").map(|x| x.1).unwrap_or(u);
    let (hostpart, tail) = if u.contains("://") {
        match rest.find(|c| c == '/' || c == '?' || c == '#') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        }
    } else {
        ("", rest)
    };
    let tail = tail.split('#').next().unwrap_or("");
    let (path, query) = tail.split_once('?').unwrap_or((tail, ""));
    let host = hostpart.rsplit('@').next().unwrap_or("").split(':').next().unwrap_or("").to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    let mut path = if path.is_empty() { "/".to_string() } else { path.to_string() };
    if path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    if path.len() > 512 {
        path.truncate(path.char_indices().take_while(|(i, _)| *i < 512).last().map(|(i, c)| i + c.len_utf8()).unwrap_or(0));
    }
    Url { host, path, query: query.to_string() }
}

pub fn query_param(query: &str, key: &str) -> String {
    for kv in query.split('&') {
        if let Some((k, v)) = kv.split_once('=') {
            if k == key {
                return percent_decode(v);
            }
        }
    }
    String::new()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => match b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                Some(v) => {
                    out.push(v);
                    i += 2;
                }
                None => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub struct Source {
    pub referrer_host: String,
    pub source: String,
    pub channel: &'static str,
}

/// Classify where a visit came from. `page_host` filters self-referrals.
pub fn classify(referrer: &str, page_host: &str, utm_source: &str, utm_medium: &str) -> Source {
    let rh = if referrer.is_empty() { String::new() } else { parse_url(referrer).host };
    let rh = if rh == page_host || rh.ends_with(&format!(".{page_host}")) && !page_host.is_empty() { String::new() } else { rh };
    let known = |h: &str| -> Option<(&'static str, &'static str)> {
        let h = h.to_ascii_lowercase();
        let is = |d: &str| h == d || h.ends_with(&format!(".{d}"));
        let any = |ds: &[&str]| ds.iter().any(|d| is(d));
        Some(if h.contains("google.") && !h.starts_with("mail.") {
            ("Google", "organic")
        } else if is("bing.com") {
            ("Bing", "organic")
        } else if is("duckduckgo.com") {
            ("DuckDuckGo", "organic")
        } else if h.contains("yahoo.") {
            ("Yahoo", "organic")
        } else if is("baidu.com") {
            ("Baidu", "organic")
        } else if h.contains("yandex.") {
            ("Yandex", "organic")
        } else if any(&["ecosia.org", "brave.com", "startpage.com"]) {
            ("Search (other)", "organic")
        } else if any(&["facebook.com", "fb.com", "fb.me", "messenger.com"]) {
            ("Facebook", "social")
        } else if any(&["instagram.com"]) {
            ("Instagram", "social")
        } else if any(&["whatsapp.com", "wa.me", "whatsapp"]) {
            ("WhatsApp", "social")
        } else if any(&["t.co", "twitter.com", "x.com"]) {
            ("X", "social")
        } else if any(&["linkedin.com", "lnkd.in"]) {
            ("LinkedIn", "social")
        } else if any(&["youtube.com", "youtu.be"]) {
            ("YouTube", "social")
        } else if any(&["reddit.com"]) {
            ("Reddit", "social")
        } else if any(&["t.me", "telegram.org", "telegram.me"]) {
            ("Telegram", "social")
        } else if any(&["pinterest.com"]) {
            ("Pinterest", "social")
        } else if any(&["mail.google.com", "outlook.live.com", "mail.yahoo.com"]) {
            ("Email", "email")
        } else if any(&["chatgpt.com", "chat.openai.com", "perplexity.ai", "claude.ai", "gemini.google.com", "copilot.microsoft.com"]) {
            ("AI assistant", "referral")
        } else {
            return None;
        })
    };
    let medium = utm_medium.to_ascii_lowercase();
    let paid = ["cpc", "ppc", "paid", "paidsearch", "paid_social", "paid-social", "display", "ads", "cpm"].contains(&medium.as_str());
    if !utm_source.is_empty() {
        let (name, ch) = known(utm_source).or_else(|| known(&format!("{utm_source}.com"))).unwrap_or(("", "referral"));
        let channel = if paid {
            "paid"
        } else if medium == "email" || medium == "newsletter" {
            "email"
        } else if medium == "social" {
            "social"
        } else if medium == "organic" {
            "organic"
        } else if medium == "push" || medium == "sms" {
            "referral"
        } else {
            ch
        };
        let source = if name.is_empty() { utm_source.to_string() } else { name.to_string() };
        return Source { referrer_host: rh, source, channel };
    }
    if rh.is_empty() {
        return Source { referrer_host: rh, source: "Direct".into(), channel: "direct" };
    }
    match known(&rh) {
        Some((name, ch)) => Source { referrer_host: rh, source: name.into(), channel: if paid { "paid" } else { ch } },
        None => Source { source: rh.clone(), referrer_host: rh, channel: "referral" },
    }
}

/// The anonymous visitor id: a keyed hash that changes every day.
///
/// SipHash-2-4 keyed with the day's 128-bit salt, over the day, the site and what
/// identifies the visitor (for a beacon: address and user agent). SipHash is a keyed
/// pseudo-random function: without the key an id says nothing about its input and
/// cannot be tested against a guessed address; the key is the salt, which is replaced
/// every day. (Before this it was a plain non-cryptographic hash with the salt as a
/// prefix, which promises less.)
pub fn visitor_id(salt: &[u8; 16], day: i64, site: &str, identity: &[&str]) -> i64 {
    #[allow(deprecated)] // the only keyed hash in std; its output is fixed by the algorithm
    let mut h = std::hash::SipHasher::new_with_keys(u64::from_le_bytes(salt[..8].try_into().unwrap()), u64::from_le_bytes(salt[8..].try_into().unwrap()));
    use std::hash::Hasher;
    h.write(&day.to_le_bytes());
    h.write(&(site.len() as u32).to_le_bytes());
    h.write(site.as_bytes());
    for part in identity {
        h.write(&(part.len() as u32).to_le_bytes());
        h.write(part.as_bytes());
    }
    h.finish() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let u = parse_url("https://www.acme.example/listing/abc/?utm_source=wa&x=1#top");
        assert_eq!((u.host.as_str(), u.path.as_str()), ("acme.example", "/listing/abc"));
        assert_eq!(query_param(&u.query, "utm_source"), "wa");
        assert_eq!(parse_url("/just/path").path, "/just/path");
        assert_eq!(parse_url("https://x.io").path, "/");
        assert_eq!(query_param("a=b%20c&d=%E0%B4%95", "a"), "b c");
        assert_eq!(query_param("a=100%", "a"), "100%");
    }

    #[test]
    fn sources() {
        let s = classify("https://www.google.co.in/", "acme.example", "", "");
        assert_eq!((s.source.as_str(), s.channel), ("Google", "organic"));
        let s = classify("https://acme.example/x", "acme.example", "", "");
        assert_eq!((s.source.as_str(), s.channel), ("Direct", "direct"));
        let s = classify("", "acme.example", "whatsapp", "social");
        assert_eq!((s.source.as_str(), s.channel), ("WhatsApp", "social"));
        let s = classify("https://blog.example.org/post", "acme.example", "", "");
        assert_eq!((s.source.as_str(), s.channel), ("blog.example.org", "referral"));
        let s = classify("", "acme.example", "google", "cpc");
        assert_eq!((s.source.as_str(), s.channel), ("Google", "paid"));
    }

    #[test]
    fn user_agents() {
        let u = parse_ua("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1");
        assert_eq!((u.device, u.browser, u.os), ("mobile", "Safari", "iOS"));
        let u = parse_ua("Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36");
        assert_eq!((u.device, u.browser, u.os), ("mobile", "Chrome", "Android"));
        let u = parse_ua("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36 Edg/126.0.0.0");
        assert_eq!((u.device, u.browser, u.os), ("desktop", "Edge", "Windows"));
        assert!(parse_ua("Googlebot/2.1 (+http://www.google.com/bot.html)").bot);
        for bot in [
            "Mozilla/5.0 AppleWebKit/537.36 (KHTML, like Gecko; compatible; GPTBot/1.2; +https://openai.com/gptbot)",
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/126.0.0.0 Safari/537.36",
            "Mozilla/5.0 (compatible; AhrefsBot/7.0; +http://ahrefs.com/robot/)",
            "python-requests/2.32.3",
            "Mozilla/5.0 (Linux; Android 11; moto g power) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36 Chrome-Lighthouse",
            "Slackbot-LinkExpanding 1.0 (+https://api.slack.com/robots)",
            "Mozilla/5.0 (compatible; YandexAccessibilityBot/3.0; +http://yandex.com/bots)",
            "PostmanRuntime/7.39.0",
            "",
        ] {
            assert!(parse_ua(bot).bot, "{bot}");
        }
        // real browsers, including ones whose names contain a listed word elsewhere
        for human in [
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:128.0) Gecko/20100101 Firefox/128.0",
            "Mozilla/5.0 (Linux; Android 14; SM-S918B) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/25.0 Chrome/121.0.0.0 Mobile Safari/537.36",
            "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 Instagram 339.0.3.12.91",
            "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 YaBrowser/24.7.0 Safari/537.36",
        ] {
            assert!(!parse_ua(human).bot, "{human}");
        }
        assert!(spam_referrer("semalt.com") && spam_referrer("abc.semalt.com"));
        assert!(!spam_referrer("notsemalt.com") && !spam_referrer("google.com") && !spam_referrer(""));
        // the visitor id: keyed (another salt, another id), stable, and different per day and site
        let (a, b) = ([7u8; 16], [8u8; 16]);
        assert_eq!(visitor_id(&a, 5, "s", &["1.2.3.4", "ua"]), visitor_id(&a, 5, "s", &["1.2.3.4", "ua"]));
        assert_ne!(visitor_id(&a, 5, "s", &["1.2.3.4", "ua"]), visitor_id(&b, 5, "s", &["1.2.3.4", "ua"]));
        assert_ne!(visitor_id(&a, 5, "s", &["1.2.3.4", "ua"]), visitor_id(&a, 6, "s", &["1.2.3.4", "ua"]));
        assert_ne!(visitor_id(&a, 5, "s", &["1.2.3.4", "ua"]), visitor_id(&a, 5, "t", &["1.2.3.4", "ua"]));
        assert_ne!(visitor_id(&a, 5, "s", &["1.2.3.4u", "a"]), visitor_id(&a, 5, "s", &["1.2.3.4", "ua"]));
        assert_eq!(country_from_tz("Asia/Calcutta"), "IN");
        assert_eq!(country_from_tz("Asia/Dubai"), "AE");
    }
}
