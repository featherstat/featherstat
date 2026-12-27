//! Scrubbing at ingest: secrets and personal data are replaced by fixed markers
//! (`[email]`, `[jwt]`, `[token]`, `[card]`, `[redacted]`, `[ip]`) before a row is
//! journaled, so the original text never reaches the journal, the database or a
//! backup. `App::ingest` runs every row of every source through `Scrubber::row`.
//!
//! The built-in detectors are hand-written and run in one pass over the bytes of a
//! string: a 256-entry table says which bytes can start anything, and nothing is
//! allocated unless something is found. Operator-defined regular expressions run
//! after it. JSON columns (event props, log attrs, metric tags) are first scanned as
//! text; only when that finds something are they parsed, cleaned value by value and
//! written back, so they stay valid JSON.

use crate::ingest::{Row, Val, CHECKS, EVENTS, LOGS, METRICS, REQUESTS, SPANS};
use ahash::AHashSet;
use serde::{Deserialize, Serialize};
use serde_json::Value as J;
use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};

pub const EMAIL: usize = 0;
pub const JWT: usize = 1;
pub const TOKEN: usize = 2;
pub const SECRET: usize = 3;
pub const CARD: usize = 4;
pub const IP: usize = 5;
pub const RULE: usize = 6;
pub const DENIED_KEY: usize = 7;
pub const USER_ID: usize = 8;
pub const KINDS: [&str; 9] = ["email", "jwt", "token", "secret", "card", "ip", "rule", "denied_key", "user_id_hashed"];
const MARK: [&str; 6] = ["[email]", "[jwt]", "[token]", "[redacted]", "[card]", "[ip]"];

/// How often each detector fired since the server started.


/// Keys of props / attrs / tags that are dropped whatever their value.
pub const DEFAULT_DENY_KEYS: &[&str] = &[
    "password", "passwd", "pwd", "secret", "token", "access_token", "refresh_token", "id_token", "api_key", "apikey", "authorization", "cookie", "set_cookie", "client_secret", "private_key", "credit_card",
    "card_number", "cvv", "cvc", "ssn",
];

/// Query parameters whose value is replaced in any URL (`?name=…` / `&name=…`), besides
/// every name the free-text rule knows (password, secret, …token, api_key, …).
pub const URL_SECRET_PARAMS: &[&str] = &[
    "key", "code", "sig", "auth", "session", "sessionid", "session_id", "sid", "otp", "pass", "pin", "ticket", "jwt", "state", "x_amz_signature", "x_amz_credential", "x_amz_security_token", "x_goog_signature",
    "x_goog_credential", "sas", "hash", "nonce",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Rule {
    pub name: String,
    pub pattern: String,
    /// What a match becomes (default `[<name>]`). `$1` etc. refer to capture groups.
    pub replacement: Option<String>,
}

impl Default for Rule {
    fn default() -> Self {
        Rule { name: String::new(), pattern: String::new(), replacement: None }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScrubCfg {
    /// Master switch: false = store everything as it arrives.
    pub enabled: bool,
    pub email: bool,
    pub jwt: bool,
    /// `Bearer …` / `Basic …` credentials and API keys with a well-known prefix.
    pub token: bool,
    /// `password=…`, `"client_secret": "…"`, and secret-looking URL query parameters.
    pub secret: bool,
    /// Card numbers: 13–19 digits with a card-network prefix that pass the Luhn check.
    pub card: bool,
    /// IPv4 / IPv6 addresses. Off by default: in logs they are mostly infrastructure.
    pub ip: bool,
    /// A `user_id` that is an email address (or trips another detector) is stored as `u-<hash>`.
    pub hash_user_id: bool,
    pub deny_keys: Vec<String>,
    /// Extra URL query parameters to redact.
    pub url_params: Vec<String>,
    pub rules: Vec<Rule>,
}

impl Default for ScrubCfg {
    fn default() -> Self {
        ScrubCfg {
            enabled: true,
            email: true,
            jwt: true,
            token: true,
            secret: true,
            card: true,
            ip: false,
            hash_user_id: true,
            deny_keys: DEFAULT_DENY_KEYS.iter().map(|s| s.to_string()).collect(),
            url_params: Vec::new(),
            rules: Vec::new(),
        }
    }
}

impl ScrubCfg {
    /// `FEATHERSTAT_SCRUB`: `off`, or a comma-separated list of the built-in detectors to
    /// run (`email,jwt,token,secret,card,ip`); a leading `+`/`-` adds to / removes from the defaults.
    pub fn from_spec(spec: &str) -> anyhow::Result<ScrubCfg> {
        let mut c = ScrubCfg::default();
        let spec = spec.trim();
        if spec.is_empty() || spec == "default" {
            return Ok(c);
        }
        if ["off", "none", "0", "false"].contains(&spec) {
            c.enabled = false;
            return Ok(c);
        }
        let parts: Vec<&str> = spec.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
        let relative = parts.iter().all(|p| p.starts_with('+') || p.starts_with('-'));
        if !relative {
            (c.email, c.jwt, c.token, c.secret, c.card, c.ip) = (false, false, false, false, false, false);
        }
        for p in parts {
            let (on, name) = match p.strip_prefix('-') {
                Some(n) => (false, n),
                None => (true, p.strip_prefix('+').unwrap_or(p)),
            };
            match name {
                "email" => c.email = on,
                "jwt" => c.jwt = on,
                "token" => c.token = on,
                "secret" | "secrets" => c.secret = on,
                "card" => c.card = on,
                "ip" => c.ip = on,
                other => anyhow::bail!("FEATHERSTAT_SCRUB: unknown detector '{other}' (email, jwt, token, secret, card, ip)"),
            }
        }
        Ok(c)
    }
}

// byte classes: what could start at this byte
const C_AT: u8 = 1;
const C_DIGIT: u8 = 2;
const C_SEP: u8 = 3; // '=' ':'
const C_QUERY: u8 = 4; // '?' '&'
const C_WORD: u8 = 5; // a letter that "eyJ…", "bearer …" or a key prefix cannot do without (chosen rare)

const fn classes() -> [u8; 256] {
    let mut t = [0u8; 256];
    t[b'@' as usize] = C_AT;
    let mut d = b'0';
    while d <= b'9' {
        t[d as usize] = C_DIGIT;
        d += 1;
    }
    t[b'=' as usize] = C_SEP;
    t[b':' as usize] = C_SEP;
    t[b'?' as usize] = C_QUERY;
    t[b'&' as usize] = C_QUERY;
    let w = b"JBbkgxpAS-";
    let mut i = 0;
    while i < w.len() {
        t[w[i] as usize] = C_WORD;
        i += 1;
    }
    t
}
static CLASS: [u8; 256] = classes();

/// (prefix, minimum number of key characters after it, must contain a digit)
const KEY_PREFIXES: &[(&str, usize, bool)] = &[
    ("sk-", 20, true),
    ("sk_live_", 10, false),
    ("sk_test_", 10, false),
    ("pk_live_", 10, false),
    ("rk_live_", 10, false),
    ("ghp_", 30, false),
    ("gho_", 30, false),
    ("ghs_", 30, false),
    ("ghu_", 30, false),
    ("ghr_", 30, false),
    ("github_pat_", 30, false),
    ("glpat-", 16, false),
    ("xoxb-", 10, true),
    ("xoxp-", 10, true),
    ("xoxa-", 10, true),
    ("xoxs-", 10, true),
    ("AKIA", 16, false),
    ("ASIA", 16, false),
    ("AIza", 30, false),
    ("npm_", 30, false),
    ("SG.", 30, false),
];

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}
fn is_local(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'%' | b'+' | b'-')
}
fn is_b64url(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'-'
}
fn is_token(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}
fn is_name(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'-'
}

/// Lower-case, `-` → `_`: how key names are compared.
fn norm(name: &[u8], buf: &mut [u8; 48]) -> usize {
    let n = name.len().min(48);
    for (i, c) in name[..n].iter().enumerate() {
        buf[i] = if *c == b'-' { b'_' } else { c.to_ascii_lowercase() };
    }
    n
}

/// Names that hold a secret wherever they appear (`name=value`, `name: value`, `"name":"value"`).
fn secret_name(n: &[u8]) -> bool {
    // cheap reject: every name below ends in one of these letters
    match n.last() {
        Some(b'd' | b't' | b'n' | b'y' | b'e') => {}
        _ => return false,
    }
    const SUFFIX: &[&[u8]] = &[b"password", b"passwd", b"secret", b"token", b"apikey", b"api_key", b"secret_key", b"private_key", b"access_key"];
    const EXACT: &[&[u8]] = &[b"pwd", b"authorization", b"signature", b"cookie", b"set_cookie", b"x_api_key", b"auth_key"];
    SUFFIX.iter().any(|s| n.ends_with(s)) || EXACT.contains(&n)
}

/// The last two letters of every name `secret_name` accepts.
const SECRET_TAILS: [u16; 8] = [tail2(b"rd"), tail2(b"wd"), tail2(b"et"), tail2(b"en"), tail2(b"ey"), tail2(b"on"), tail2(b"re"), tail2(b"ie")];
const fn tail2(t: &[u8; 2]) -> u16 {
    ((t[0] as u16) << 8) | t[1] as u16
}

fn trivial_value(v: &[u8]) -> bool {
    v.is_empty()
        || v.iter().all(|c| *c == b'*' || *c == b'x' || *c == b'X' || *c == b'.')
        || (v[0] == b'[' && v[v.len() - 1] == b']')
        || [&b"null"[..], b"none", b"nil", b"true", b"false", b"undefined", b"redacted", b"<redacted>", b"missing", b"invalid", b"expired", b"required"].iter().any(|t| v.eq_ignore_ascii_case(t))
}

fn luhn(d: &[u8]) -> bool {
    let mut sum = 0u32;
    for (i, c) in d.iter().rev().enumerate() {
        let mut x = (*c - b'0') as u32;
        if i % 2 == 1 {
            x *= 2;
            if x > 9 {
                x -= 9;
            }
        }
        sum += x;
    }
    sum % 10 == 0
}

/// Digits that start like a payment card of that length, and pass the Luhn check.
pub fn is_card(d: &[u8]) -> bool {
    let n = d.len();
    if !(13..=19).contains(&n) {
        return false;
    }
    let p = |k: usize| d[..k].iter().fold(0u32, |a, c| a * 10 + (*c - b'0') as u32);
    let (p2, p3, p4) = (p(2), p(3), p(4));
    let brand = if d[0] == b'4' {
        matches!(n, 13 | 16 | 19) // Visa
    } else if (51..=55).contains(&p2) || (2221..=2720).contains(&p4) {
        n == 16 // Mastercard
    } else if p2 == 34 || p2 == 37 {
        n == 15 // American Express
    } else if p4 == 6011 || p2 == 65 || (644..=649).contains(&p3) || p2 == 62 || (3528..=3589).contains(&p4) {
        n >= 16 // Discover, UnionPay, JCB
    } else if (300..=305).contains(&p3) || p2 == 36 || p2 == 38 {
        n >= 14 // Diners
    } else {
        false
    };
    brand && luhn(d) && !d.iter().all(|c| *c == d[0])
}

struct Out<'a> {
    src: &'a str,
    buf: Option<String>,
    last: usize,
}

impl<'a> Out<'a> {
    fn put(&mut self, start: usize, end: usize, with: &str) {
        let buf = self.buf.get_or_insert_with(|| String::with_capacity(self.src.len()));
        buf.push_str(&self.src[self.last..start]);
        buf.push_str(with);
        self.last = end;
    }
    fn finish(mut self) -> Cow<'a, str> {
        match self.buf.take() {
            Some(mut b) => {
                b.push_str(&self.src[self.last..]);
                Cow::Owned(b)
            }
            None => Cow::Borrowed(self.src),
        }
    }
}

pub struct Scrubber {
    pub cfg: ScrubCfg,
    deny: AHashSet<Vec<u8>>,
    params: AHashSet<Vec<u8>>,
    rules: Vec<(regex::Regex, String)>,
    /// which two-letter endings (as `tail & 4095`) a denied key can have
    deny_tails: Vec<bool>,
    /// nothing to do at all
    idle: bool,
    /// how often each detector fired (kept across a settings change)
    pub hits: std::sync::Arc<[AtomicU64; 9]>,
}

impl Scrubber {
    pub fn new(cfg: ScrubCfg) -> anyhow::Result<Scrubber> {
        let key = |s: &str| {
            let mut b = [0u8; 48];
            let n = norm(s.trim().as_bytes(), &mut b);
            b[..n].to_vec()
        };
        let deny: AHashSet<Vec<u8>> = cfg.deny_keys.iter().filter(|k| !k.trim().is_empty()).map(|k| key(k)).collect();
        let mut deny_tails = vec![false; 4096];
        for k in &deny {
            // (as the name is written, `-` and `_` both end up in the table)
            let n = k.len();
            let ends: Vec<u8> = if n >= 1 && k[n - 1] == b'_' { vec![b'_', b'-'] } else { k[n.saturating_sub(1)..].to_vec() };
            let before: Vec<u8> = if n >= 2 && k[n - 2] == b'_' { vec![b'_', b'-'] } else if n >= 2 { vec![k[n - 2]] } else { (0..=255).collect() };
            for a in &before {
                for z in &ends {
                    deny_tails[(((*a as usize) << 8) | *z as usize) & 4095] = true;
                }
            }
        }
        let params = URL_SECRET_PARAMS.iter().map(|k| key(k)).chain(cfg.url_params.iter().filter(|k| !k.trim().is_empty()).map(|k| key(k))).collect();
        let mut rules = Vec::new();
        for r in &cfg.rules {
            if r.pattern.is_empty() {
                continue;
            }
            if r.pattern.len() > 1000 {
                anyhow::bail!("scrub rule '{}': pattern longer than 1000 characters", r.name);
            }
            let re = regex::RegexBuilder::new(&r.pattern).size_limit(1 << 20).build().map_err(|e| anyhow::anyhow!("scrub rule '{}': {e}", r.name))?;
            if re.is_match("") {
                anyhow::bail!("scrub rule '{}': the pattern matches the empty string", r.name);
            }
            let name: String = r.name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(32).collect();
            rules.push((re, r.replacement.clone().unwrap_or_else(|| format!("[{}]", if name.is_empty() { "redacted" } else { &name }))));
        }
        let idle = !cfg.enabled || (!(cfg.email || cfg.jwt || cfg.token || cfg.secret || cfg.card || cfg.ip) && rules.is_empty() && cfg.deny_keys.is_empty());
        Ok(Scrubber { cfg, deny, params, rules, deny_tails, idle, hits: Default::default() })
    }

    /// The one pass. With `detect` it stops at the first finding and returns
    /// `(true, _)`; `json` also reports denied keys (`"key":`).
    fn scan<'a>(&self, s: &'a str, detect: bool, json: bool) -> (bool, Cow<'a, str>) {
        let b = s.as_bytes();
        let n = b.len();
        let c = &self.cfg;
        let mut out = Out { src: s, buf: None, last: 0 };
        let mut i = 0;
        macro_rules! hit {
            ($kind:expr, $start:expr, $end:expr) => {{
                if detect {
                    return (true, Cow::Borrowed(s));
                }
                self.hits[$kind].fetch_add(1, Ordering::Relaxed);
                out.put($start, $end, MARK[$kind]);
                i = $end;
                continue;
            }};
        }
        while i < n {
            // (the tight loop: most bytes start nothing)
            while i < n && CLASS[b[i] as usize] == 0 {
                i += 1;
            }
            if i >= n {
                break;
            }
            let class = CLASS[b[i] as usize];
            match class {
                C_AT if c.email => {
                    // (bytes above 0x7f: letters outside ASCII are part of names and domains too)
                    let mut st = i;
                    while st > out.last && (is_local(b[st - 1]) || b[st - 1] >= 0x80) && i - st < 64 {
                        st -= 1;
                    }
                    // a local part does not start with a dot (or in the middle of a character)
                    while st < i && (b[st] == b'.' || !s.is_char_boundary(st)) {
                        st += 1;
                    }
                    let mut e = i + 1;
                    let mut dot = 0;
                    while e < n && (b[e].is_ascii_alphanumeric() || b[e] == b'.' || b[e] == b'-' || b[e] >= 0x80) && e - i < 254 {
                        if b[e] == b'.' {
                            dot = e;
                        }
                        e += 1;
                    }
                    while e > i + 1 && (b[e - 1] == b'.' || b[e - 1] == b'-' || !s.is_char_boundary(e)) {
                        e -= 1;
                        if dot >= e {
                            dot = b[i..e].iter().rposition(|x| *x == b'.').map(|p| p + i).unwrap_or(0);
                        }
                    }
                    let tld = if dot > i + 1 { &b[dot + 1..e] } else { &b[0..0] };
                    if st < i && tld.len() >= 2 && tld.iter().all(|x| x.is_ascii_alphabetic() || *x >= 0x80) {
                        hit!(EMAIL, st, e);
                    }
                }
                C_DIGIT => {
                    let prev = if i > 0 { b[i - 1] } else { b' ' };
                    // a digit run glued to a word (a hex id, `v2`, `utf8`) is neither a card nor an address
                    if is_word(prev) || prev == b'.' {
                        i += 1;
                        while i < n && b[i].is_ascii_digit() {
                            i += 1;
                        }
                        continue;
                    }
                    let mut e = i;
                    while e < n && b[e].is_ascii_digit() {
                        e += 1;
                    }
                    if c.ip && e - i <= 3 && !is_word(prev) && prev != b'.' {
                        // a.b.c.d with every part at most 255
                        let (mut p, mut parts, mut ok) = (i, 0, true);
                        while parts < 4 {
                            let s0 = p;
                            let mut v = 0u32;
                            while p < n && b[p].is_ascii_digit() && p - s0 < 3 {
                                v = v * 10 + (b[p] - b'0') as u32;
                                p += 1;
                            }
                            if p == s0 || v > 255 {
                                ok = false;
                                break;
                            }
                            parts += 1;
                            if parts < 4 {
                                if p < n && b[p] == b'.' {
                                    p += 1;
                                } else {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        let after = if p < n { b[p] } else { b' ' };
                        if ok && !is_word(after) && !(after == b'.' && p + 1 < n && b[p + 1].is_ascii_digit()) {
                            hit!(IP, i, p);
                        }
                    }
                    if c.card && !is_word(prev) && prev != b'.' {
                        let mut digits = [0u8; 19];
                        let mut nd = 0;
                        let mut end = e;
                        let first = e - i;
                        if (13..=19).contains(&first) {
                            digits[..first].copy_from_slice(&b[i..e]);
                            nd = first;
                        } else if first == 4 && e < n && (b[e] == b' ' || b[e] == b'-') {
                            // 4-4-4-4, 4-6-5 and the like, one kind of separator throughout
                            let sep = b[e];
                            digits[..4].copy_from_slice(&b[i..e]);
                            nd = 4;
                            let mut groups = 1;
                            let mut p = e;
                            while p < n && b[p] == sep && nd < 19 {
                                let g0 = p + 1;
                                let mut g = g0;
                                while g < n && b[g].is_ascii_digit() {
                                    g += 1;
                                }
                                let len = g - g0;
                                if !(2..=7).contains(&len) || nd + len > 19 {
                                    break;
                                }
                                digits[nd..nd + len].copy_from_slice(&b[g0..g]);
                                nd += len;
                                groups += 1;
                                p = g;
                                end = g;
                            }
                            if groups < 3 {
                                nd = 0;
                            }
                        }
                        let after = if end < n { b[end] } else { b' ' };
                        if nd >= 13 && !is_word(after) && !(after == b'.' && end + 1 < n && b[end + 1].is_ascii_digit()) && is_card(&digits[..nd]) {
                            hit!(CARD, i, end);
                        }
                    }
                    i = e;
                    continue;
                }
                C_SEP => {
                    if c.ip && b[i] == b':' {
                        // the first colon of a token that parses as an IPv6 address
                        let mut st = i;
                        while st > out.last && b[st - 1].is_ascii_hexdigit() {
                            st -= 1;
                        }
                        let before = if st > 0 { b[st - 1] } else { b' ' };
                        if before != b':' && !is_word(before) {
                            let mut e = i;
                            let mut colons = 0;
                            while e < n && (b[e].is_ascii_hexdigit() || b[e] == b':' || b[e] == b'.') && e - st < 45 {
                                colons += (b[e] == b':') as usize;
                                e += 1;
                            }
                            while e > i && (b[e - 1] == b'.' || (b[e - 1] == b':' && !(e >= 2 && b[e - 2] == b':'))) {
                                colons -= (b[e - 1] == b':') as usize;
                                e -= 1;
                            }
                            let after = if e < n { b[e] } else { b' ' };
                            if colons >= 2 && !is_word(after) && s[st..e].parse::<std::net::Ipv6Addr>().is_ok() {
                                hit!(IP, st, e);
                            }
                        }
                    }
                    if c.secret || json {
                        // the name before the separator: `name=`, `name: `, `"name": `
                        let mut p = i;
                        while p > out.last && b[p - 1] == b' ' && i - p < 2 {
                            p -= 1;
                        }
                        let quoted = p > out.last && (b[p - 1] == b'"' || b[p - 1] == b'\'');
                        if quoted {
                            p -= 1;
                            if p > out.last && b[p - 1] == b'\\' {
                                p -= 1;
                            }
                        }
                        let ne = p;
                        // every secret name ends in one of a few letter pairs, and (JSON) every
                        // denied key's ending is in a small table: most names stop here
                        let tail = if ne >= out.last + 2 { ((b[ne - 2].to_ascii_lowercase() as usize) << 8) | b[ne - 1].to_ascii_lowercase() as usize } else { 0 };
                        let maybe = (c.secret && SECRET_TAILS.contains(&(tail as u16))) || (json && detect && quoted && self.deny_tails[tail & 4095]);
                        while maybe && p > out.last && is_name(b[p - 1]) && ne - p < 48 {
                            p -= 1;
                        }
                        if p < ne {
                            let mut buf = [0u8; 48];
                            let len = norm(&b[p..ne], &mut buf);
                            let name = &buf[..len];
                            if json && detect && quoted && self.deny.contains(name) {
                                return (true, Cow::Borrowed(s));
                            }
                            if c.secret && secret_name(name) {
                                let mut v = i + 1;
                                while v < n && b[v] == b' ' && v - i < 3 {
                                    v += 1;
                                }
                                let mut q = 0u8;
                                if v + 1 < n && b[v] == b'\\' && b[v + 1] == b'"' {
                                    v += 1;
                                }
                                if v < n && (b[v] == b'"' || b[v] == b'\'') {
                                    q = b[v];
                                    v += 1;
                                }
                                // `Authorization: Bearer <credential>`: keep the scheme
                                for scheme in ["bearer ", "basic ", "token ", "digest "] {
                                    if n - v > scheme.len() && b[v..v + scheme.len()].eq_ignore_ascii_case(scheme.as_bytes()) {
                                        v += scheme.len();
                                        break;
                                    }
                                }
                                let whole_line = name.ends_with(b"cookie");
                                let mut e = v;
                                while e < n {
                                    let x = b[e];
                                    let stop = if q != 0 {
                                        x == q || x == b'\n' || (x == b'\\' && e + 1 < n && b[e + 1] == q)
                                    } else if whole_line {
                                        x == b'\n' || x == b'"' || x == b'\''
                                    } else {
                                        x.is_ascii_whitespace() || matches!(x, b'&' | b',' | b';' | b')' | b'}' | b']' | b'"' | b'\'' | b'<' | b'>' | b'\\')
                                    };
                                    if stop {
                                        break;
                                    }
                                    e += 1;
                                }
                                let val = &b[v..e];
                                // `token: expired` is prose; `token: 9f8a7c…` is not
                                let prose = b[i] == b':' && q == 0 && !quoted && val.len() < 16 && val.iter().all(|x| x.is_ascii_alphabetic());
                                let marked = MARK.iter().any(|m| b[v..].starts_with(m.as_bytes()));
                                if !trivial_value(val) && !prose && !marked && s.is_char_boundary(e) {
                                    hit!(SECRET, v, e);
                                }
                            }
                        }
                    }
                }
                C_QUERY if c.secret => {
                    let st = i + 1;
                    let mut p = st;
                    while p < n && (is_name(b[p]) || b[p] == b'.') && p - st < 48 {
                        p += 1;
                    }
                    if p > st && p < n && b[p] == b'=' {
                        let mut buf = [0u8; 48];
                        let len = norm(&b[st..p], &mut buf);
                        let name = &buf[..len];
                        if self.params.contains(name) || secret_name(name) {
                            let v = p + 1;
                            let mut e = v;
                            while e < n && !b[e].is_ascii_whitespace() && !matches!(b[e], b'&' | b'#' | b'"' | b'\'' | b'<' | b'>' | b')' | b'\\') {
                                e += 1;
                            }
                            if !trivial_value(&b[v..e]) && !MARK.iter().any(|m| b[v..].starts_with(m.as_bytes())) && s.is_char_boundary(e) {
                                hit!(SECRET, v, e);
                            }
                        }
                    }
                }
                C_WORD if c.jwt || c.token => {
                    let x = b[i];
                    if x == b'J' {
                        // "eyJ": the start of a base64url JSON object, i.e. of a JWT
                        if c.jwt && i >= 2 && i - 2 >= out.last && b[i - 2] == b'e' && b[i - 1] == b'y' && !(i >= 3 && (is_word(b[i - 3]) || b[i - 3] == b'-')) {
                            let st = i - 2;
                            let seg = |from: usize| {
                                let mut e = from;
                                while e < n && is_b64url(b[e]) {
                                    e += 1;
                                }
                                e
                            };
                            let e1 = seg(st);
                            if e1 - st >= 10 && e1 < n && b[e1] == b'.' {
                                let e2 = seg(e1 + 1);
                                if e2 - e1 > 10 && e2 < n && b[e2] == b'.' {
                                    let e3 = seg(e2 + 1);
                                    hit!(JWT, st, e3);
                                }
                            }
                        }
                    } else if c.token {
                        // where the word this byte belongs to would start, for each thing it could be
                        let st = match x {
                            b'k' if i >= 1 && matches!(b[i - 1], b's' | b'p' | b'r') => i - 1,
                            b'p' if i >= 1 && b[i - 1] == b'n' => i - 1,
                            b'k' | b'p' => usize::MAX,
                            _ => i,
                        };
                        let prev = if st == 0 || st == usize::MAX { b' ' } else { b[st - 1] };
                        if st != usize::MAX && st >= out.last && !is_word(prev) && (prev != b'-' || x == b'-') {
                            let rest = &b[st..];
                            if x == b'b' || x == b'B' {
                                for scheme in ["bearer ", "basic "] {
                                    if rest.len() > scheme.len() && rest[..scheme.len()].eq_ignore_ascii_case(scheme.as_bytes()) {
                                        let v = st + scheme.len();
                                        let mut e = v;
                                        while e < n && is_token(b[e]) {
                                            e += 1;
                                        }
                                        if e - v >= 16 {
                                            hit!(TOKEN, v, e);
                                        }
                                    }
                                }
                            } else if x == b'-' {
                                if rest.starts_with(b"-----BEGIN ") && rest[..rest.len().min(64)].windows(11).any(|w| w == b"PRIVATE KEY") {
                                    let e = match s[st..].find("-----END ") {
                                        Some(p) => {
                                            let tail = st + p + 9;
                                            s[tail..].find("-----").map(|q| tail + q + 5).unwrap_or(n)
                                        }
                                        None => n,
                                    };
                                    hit!(TOKEN, st, e);
                                }
                            } else {
                                for (prefix, min, digit) in KEY_PREFIXES {
                                    if rest.starts_with(prefix.as_bytes()) {
                                        let v = st + prefix.len();
                                        let mut e = v;
                                        let mut has_digit = false;
                                        while e < n && (is_b64url(b[e]) || (b[e] == b'.' && e + 1 < n && is_b64url(b[e + 1]))) {
                                            has_digit |= b[e].is_ascii_digit();
                                            e += 1;
                                        }
                                        if e - v >= *min && (has_digit || !digit) {
                                            hit!(TOKEN, st, e);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if detect {
            return (false, Cow::Borrowed(s));
        }
        (out.buf.is_some(), out.finish())
    }

    /// Free text (a log message, a route, a path): findings replaced by their markers.
    pub fn text<'a>(&self, s: &'a str) -> Cow<'a, str> {
        if self.idle || s.is_empty() {
            return Cow::Borrowed(s);
        }
        let (_, mut out) = self.scan(s, false, false);
        for (re, with) in &self.rules {
            if re.is_match(&out) {
                self.hits[RULE].fetch_add(1, Ordering::Relaxed);
                out = Cow::Owned(re.replace_all(&out, with.as_str()).into_owned());
            }
        }
        out
    }

    fn denied(&self, key: &str) -> bool {
        let mut buf = [0u8; 48];
        let n = norm(key.as_bytes(), &mut buf);
        key.len() <= 48 && self.deny.contains(&buf[..n])
    }

    fn walk(&self, v: &mut J, depth: usize) {
        match v {
            J::String(s) => {
                if let Cow::Owned(t) = self.text(s) {
                    *s = t;
                }
            }
            J::Number(num) => {
                if self.cfg.card && num.is_u64() {
                    let t = num.to_string();
                    if is_card(t.as_bytes()) {
                        self.hits[CARD].fetch_add(1, Ordering::Relaxed);
                        *v = J::String(MARK[CARD].into());
                    }
                }
            }
            J::Array(a) if depth < 16 => a.iter_mut().for_each(|x| self.walk(x, depth + 1)),
            J::Object(m) if depth < 16 => {
                let before = m.len();
                m.retain(|k, _| !self.denied(k));
                self.hits[DENIED_KEY].fetch_add((before - m.len()) as u64, Ordering::Relaxed);
                let mut rename = Vec::new();
                for (k, x) in m.iter_mut() {
                    let mut buf = [0u8; 48];
                    let len = norm(k.as_bytes(), &mut buf);
                    if self.cfg.secret && k.len() <= 48 && secret_name(&buf[..len]) && matches!(x, J::String(_) | J::Number(_)) {
                        let trivial = matches!(x, J::String(s) if trivial_value(s.as_bytes()));
                        if !trivial {
                            self.hits[SECRET].fetch_add(1, Ordering::Relaxed);
                            *x = J::String(MARK[SECRET].into());
                        }
                    } else {
                        self.walk(x, depth + 1);
                    }
                    if let Cow::Owned(nk) = self.text(k) {
                        rename.push((k.clone(), nk));
                    }
                }
                for (old, new) in rename {
                    if let Some(x) = m.remove(&old) {
                        m.insert(new, x);
                    }
                }
            }
            _ => {}
        }
    }

    /// A JSON object as text. None = nothing to change.
    pub fn json(&self, text: &str) -> Option<String> {
        if self.idle {
            return None;
        }
        let suspect = self.scan(text, true, true).0 || self.rules.iter().any(|(re, _)| re.is_match(text));
        if !suspect {
            return None;
        }
        match serde_json::from_str::<J>(text) {
            Ok(mut v) => {
                self.walk(&mut v, 0);
                Some(v.to_string())
            }
            // not JSON after all: nothing of it is kept
            Err(_) => Some("{}".into()),
        }
    }

    /// The stable stand-in for a user id that is itself personal data (an email address).
    pub fn pseudonym(id: &str) -> String {
        format!("u-{:016x}", xxhash_rust::xxh3::xxh3_64(id.trim().to_lowercase().as_bytes()))
    }

    /// A user id as it is stored: unchanged, unless it trips a detector.
    pub fn user_id<'a>(&self, id: &'a str) -> Cow<'a, str> {
        if self.idle || !self.cfg.hash_user_id || id.is_empty() {
            return Cow::Borrowed(id);
        }
        if self.scan(id, true, false).0 {
            self.hits[USER_ID].fetch_add(1, Ordering::Relaxed);
            return Cow::Owned(Self::pseudonym(id));
        }
        Cow::Borrowed(id)
    }

    fn col(&self, row: &mut Row, i: usize) {
        match &mut row.v[i] {
            Val::S(s) => {
                if let Cow::Owned(t) = self.text(s) {
                    *s = t;
                }
            }
            Val::J(Some(s)) => {
                if let Some(t) = self.json(s) {
                    row.v[i] = if t == "{}" { Val::J(None) } else { Val::J(Some(t)) };
                }
            }
            _ => {}
        }
    }

    /// Clean one row of dataset `ds` in place, before it is journaled.
    pub fn row(&self, ds: usize, row: &mut Row) {
        if self.idle {
            return;
        }
        use crate::ingest::ev;
        match ds {
            EVENTS => {
                if let Val::S(u) = &mut row.v[ev::USER] {
                    if let Cow::Owned(t) = self.user_id(u) {
                        *u = t;
                    }
                }
                for i in [ev::NAME, ev::PATH, ev::UTM_SOURCE, ev::UTM_MEDIUM, ev::UTM_CAMPAIGN, ev::PROPS] {
                    self.col(row, i);
                }
            }
            // route
            REQUESTS => self.col(row, 4),
            // message, attrs
            LOGS => {
                self.col(row, 3);
                self.col(row, 4);
            }
            // tags
            METRICS => self.col(row, 4),
            // name, status message, attrs
            SPANS => {
                self.col(row, 2);
                self.col(row, 11);
                self.col(row, 12);
            }
            // url, error
            CHECKS => {
                self.col(row, 1);
                self.col(row, 5);
            }
            _ => {}
        }
    }
}

impl Scrubber {
    pub fn hits_json(&self) -> J {
        let mut m = serde_json::Map::new();
        for (i, k) in KINDS.iter().enumerate() {
            m.insert(k.to_string(), J::from(self.hits[i].load(Ordering::Relaxed)));
        }
        J::Object(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Scrubber {
        Scrubber::new(ScrubCfg { ip: true, ..Default::default() }).unwrap()
    }
    fn def() -> Scrubber {
        Scrubber::new(ScrubCfg::default()).unwrap()
    }

    #[test]
    fn emails() {
        let s = def();
        assert_eq!(s.text("login failed for alice.smith+test@example.co.uk from web"), "login failed for [email] from web");
        assert_eq!(s.text("to=<bob@mail.example.com>, cc=carol@x.io."), "to=<[email]>, cc=[email].");
        assert_eq!(s.text("ünïcode jörg@example.de ok"), "ünïcode [email] ok");
        // not addresses
        for keep in ["react@18.3.1 installed", "user@localhost", "@scope/package", "a @ b", "price @ 5.00", "x@y", "meet @alice at 5"] {
            assert_eq!(s.text(keep), keep);
        }
    }

    #[test]
    fn jwts_and_tokens() {
        let s = def();
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4ifQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        assert_eq!(s.text(&format!("auth ok jwt {jwt} done")), "auth ok jwt [jwt] done");
        assert_eq!(s.text(&format!("Authorization: Bearer {jwt}")), "Authorization: Bearer [redacted]");
        assert_eq!(s.text(&format!("got header 'Bearer {jwt}'")), "got header 'Bearer [token]'");
        assert_eq!(s.text("Authorization: Bearer abcdef0123456789abcdef0123456789"), "Authorization: Bearer [redacted]");
        assert_eq!(s.text("sent header bearer abcdef0123456789abcdef"), "sent header bearer [token]");
        assert_eq!(s.text("stripe key sk_live_51H8xY2eZvKYlo2C0aBcDeF used"), "stripe key [token] used");
        assert_eq!(s.text("gh ghp_abcdefghijklmnopqrstuvwxyz0123456789 x"), "gh [token] x");
        assert_eq!(s.text("aws AKIAIOSFODNN7EXAMPLE."), "aws [token].");
        assert_eq!(s.text("openai sk-proj-abc123def456ghi789jkl012mno"), "openai [token]");
        assert_eq!(s.text("key:\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nxyz\n-----END RSA PRIVATE KEY-----\nafter"), "key:\n[token]\nafter");
        // not tokens
        for keep in ["eyJ is how a JWT starts", "basic authentication is required", "the bearer of this letter", "sk-learn is installed", "task-runner started", "risk_level=3"] {
            assert_eq!(s.text(keep), keep);
        }
    }

    #[test]
    fn secrets_by_name() {
        let s = def();
        assert_eq!(s.text("connecting with password=hunter2 to db"), "connecting with password=[redacted] to db");
        assert_eq!(s.text(r#"body {"user":"al","password":"s3cr3t!","n":1}"#), r#"body {"user":"al","password":"[redacted]","n":1}"#);
        assert_eq!(s.text("api_key: 9f8a7c6b5d4e"), "api_key: [redacted]");
        assert_eq!(s.text("X-Api-Key: abcd-1234"), "X-Api-Key: [redacted]");
        assert_eq!(s.text("db_password='p w d' ok"), "db_password='[redacted]' ok");
        assert_eq!(s.text("Cookie: sid=abc; theme=dark"), "Cookie: [redacted]");
        assert_eq!(s.text("aws_secret_access_key=wJalrXUtnFEMI/K7MDENG/bPxRfiCY"), "aws_secret_access_key=[redacted]");
        // prose and non-values stay
        for keep in ["token: expired", "password: required", "invalid token", "password=*****", "token=null", "cache key: user:123", "exit code=1", "status code: 404", "secret=[redacted]"] {
            assert_eq!(s.text(keep), keep);
        }
    }

    #[test]
    fn url_parameters() {
        let s = def();
        assert_eq!(s.text("GET /cb?code=4/0AX4XfWh&state=xyz123&page=2 200"), "GET /cb?code=[redacted]&state=[redacted]&page=2 200");
        assert_eq!(s.text("https://x.io/reset?token=abc123&utm_source=mail#top"), "https://x.io/reset?token=[redacted]&utm_source=mail#top");
        assert_eq!(s.text("/dl?X-Amz-Signature=deadbeef&X-Amz-Date=2026"), "/dl?X-Amz-Signature=[redacted]&X-Amz-Date=2026");
        assert_eq!(s.text("/search?q=shoes&sort=price&key=AIzaXYZ"), "/search?q=shoes&sort=price&key=[redacted]");
        let custom = Scrubber::new(ScrubCfg { url_params: vec!["invite".into()], ..Default::default() }).unwrap();
        assert_eq!(custom.text("/join?invite=abc&x=1"), "/join?invite=[redacted]&x=1");
        for keep in ["/search?q=key&page=2", "a & b = c", "R&D budget=5", "/p?keyboard=us"] {
            assert_eq!(s.text(keep), keep);
        }
    }

    #[test]
    fn cards() {
        let s = def();
        assert_eq!(s.text("paid with 4111111111111111 ok"), "paid with [card] ok");
        assert_eq!(s.text("card=4111 1111 1111 1111;"), "card=[card];");
        assert_eq!(s.text("card 5500-0000-0000-0004 exp"), "card [card] exp");
        assert_eq!(s.text("amex 3782 822463 10005"), "amex [card]");
        assert_eq!(s.text("amex 378282246310005."), "amex [card].");
        // things that are not cards
        for keep in [
            "order 4000001234567891 shipped",              // fails Luhn
            "order 1234567890123452 shipped",              // passes Luhn, no card network starts with 1
            "ts=1795367712934 ns=1795367712934000000",     // timestamps
            "uuid 550e8400-e29b-41d4-a716-446655440000",   // UUID
            "sha 4111111111111111a9f3",                    // part of a hex string
            "id a4111111111111111",                        // glued to a word
            "ratio 0.4111111111111111",                    // a float
            "sum 4111111111111111.25",                     // a decimal amount
            "v 4.11.1 build 4111 1111",                    // version strings, short groups
            "phone +91 98470 12345",                       // phone number
            "4444444444444444",                            // one digit repeated
            "sha256 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
            "span 4539578763621486000000",                 // too long
        ] {
            assert_eq!(s.text(keep), keep, "{keep}");
        }
        assert!(is_card(b"4539578763621486") && is_card(b"6011111111111117") && is_card(b"30569309025904"));
        assert!(!is_card(b"4539578763621487"));
    }

    #[test]
    fn ips_only_when_asked() {
        let off = def();
        assert_eq!(off.text("peer 203.0.113.9 and 2001:db8::1"), "peer 203.0.113.9 and 2001:db8::1");
        let s = all();
        assert_eq!(s.text("peer 203.0.113.9:8080 closed"), "peer [ip]:8080 closed");
        assert_eq!(s.text("from 2001:db8:85a3::8a2e:370:7334, then ::1"), "from [ip], then [ip]");
        assert_eq!(s.text("[fe80::1]:443 up"), "[[ip]]:443 up");
        for keep in ["version v1.2.3.4", "at 10:11:12 done", "mac aa:bb:cc:dd:ee:ff", "1.2.3", "999.1.1.1", "build 1.2.3.4.5", "ratio 1:2", "key: value", "std::fmt::Display"] {
            assert_eq!(s.text(keep), keep, "{keep}");
        }
    }

    #[test]
    fn json_columns() {
        let s = def();
        // nothing to do: left alone, not even re-serialised
        assert_eq!(s.json(r#"{"plan":"pro","n":3,"route":"/a/:id","sha":"9f86d081884c7d65"}"#), None);
        let got: J = serde_json::from_str(&s.json(r#"{"plan":"pro","email":"a@b.io","Password":"x","card":4111111111111111,"nested":{"authorization":"Bearer abc","note":"mail bob@x.org"},"list":["eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc"],"csrf_token":"zzz"}"#).unwrap()).unwrap();
        assert_eq!(got, serde_json::json!({"plan":"pro","email":"[email]","card":"[card]","nested":{"note":"mail [email]"},"list":["[jwt]"],"csrf_token":"[redacted]"}));
        // a key that is itself an address
        let got: J = serde_json::from_str(&s.json(r#"{"al@x.io":1}"#).unwrap()).unwrap();
        assert_eq!(got, serde_json::json!({"[email]": 1}));
        // operator deny list
        let c = Scrubber::new(ScrubCfg { deny_keys: vec!["Phone-Number".into()], ..Default::default() }).unwrap();
        assert_eq!(c.json(r#"{"phone_number":"1","a":1}"#).unwrap(), r#"{"a":1}"#);
        assert_eq!(c.json(r#"{"password":"kept: not on this list","a":1}"#).unwrap(), r#"{"password":"[redacted]","a":1}"#);
    }

    #[test]
    fn operator_rules() {
        let c = ScrubCfg { rules: vec![Rule { name: "nhs".into(), pattern: r"\b\d{3} \d{3} \d{4}\b".into(), replacement: None }, Rule { name: "acct".into(), pattern: r"acct_(\w{2})\w+".into(), replacement: Some("acct_$1…".into()) }], ..Default::default() };
        let s = Scrubber::new(c).unwrap();
        assert_eq!(s.text("patient 943 476 5919 seen, acct_ab12345"), "patient [nhs] seen, acct_ab…");
        assert!(s.json(r#"{"n":"943 476 5919"}"#).unwrap().contains("[nhs]"));
        assert!(Scrubber::new(ScrubCfg { rules: vec![Rule { name: "bad".into(), pattern: "(".into(), replacement: None }], ..Default::default() }).is_err());
        assert!(Scrubber::new(ScrubCfg { rules: vec![Rule { name: "empty".into(), pattern: "a*".into(), replacement: None }], ..Default::default() }).is_err());
    }

    #[test]
    fn switches() {
        let off = Scrubber::new(ScrubCfg { enabled: false, ..Default::default() }).unwrap();
        assert_eq!(off.text("a@b.io password=pw1"), "a@b.io password=pw1");
        let only = Scrubber::new(ScrubCfg::from_spec("email").unwrap()).unwrap();
        assert_eq!(only.text("a@b.io password=pw1 4111111111111111"), "[email] password=pw1 4111111111111111");
        let minus = Scrubber::new(ScrubCfg::from_spec("-email,+ip").unwrap()).unwrap();
        assert_eq!(minus.text("a@b.io 10.0.0.1 password=pw1"), "a@b.io [ip] password=[redacted]");
        assert!(!ScrubCfg::from_spec("off").unwrap().enabled);
        assert!(ScrubCfg::from_spec("emails").is_err());
    }

    #[test]
    fn user_ids() {
        let s = def();
        assert_eq!(s.user_id("u-ab12"), "u-ab12");
        assert_eq!(s.user_id("12345"), "12345");
        let h = s.user_id("Alice@Example.com").into_owned();
        assert!(h.starts_with("u-") && h.len() == 18);
        assert_eq!(h, Scrubber::pseudonym(" alice@example.com "));
    }

    #[test]
    fn rows() {
        let s = def();
        let mut r = Row { ts: 1, v: vec![Val::S("api".into()), Val::S("h".into()), Val::S("info".into()), Val::S("user bob@x.org paid 4111111111111111".into()), Val::J(Some(r#"{"token":"abc","k":"v"}"#.into()))] };
        s.row(LOGS, &mut r);
        assert_eq!(r.s(3), "user [email] paid [card]");
        assert!(matches!(&r.v[4], Val::J(Some(t)) if t == r#"{"k":"v"}"#));
        let mut r = Row { ts: 1, v: vec![Val::S("api".into()), Val::S("h".into()), Val::S("info".into()), Val::S("m".into()), Val::J(Some(r#"{"password":"abc"}"#.into()))] };
        s.row(LOGS, &mut r);
        assert!(matches!(&r.v[4], Val::J(None)));
    }

    /// `cargo test --release scrub_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn scrub_speed() {
        let clean = [
            "GET /api/v1/listings/48213 200 134ms request_id=9f8a7c6b5d4e3f2a trace=4bf92f3577b34da6a3ce929d0e0e4736",
            "request completed user session cache miss upstream timeout retry connection pool id=482910 took=12.41ms",
            "order 4000001234567891 shipped to warehouse 12 version 1.14.2 at 2026-12-24T10:11:12Z uuid 550e8400-e29b-41d4-a716-446655440000",
            "upstream 10.0.3.17:8080 failed: connection reset by peer (attempt 2) sha=9f86d081884c7d659a2feaa0c55ad015a3bf4f1b",
        ];
        let dirty = ["login failed for alice@example.com from 203.0.113.9 password=hunter2", "charge declined card 4111 1111 1111 1111 token=tok_1234 Authorization: Bearer abcdef0123456789abcdef0123456789"];
        let attrs = r#"{"route":"/api/v1/listings/:id","status":200,"request_id":"9f8a7c6b5d4e3f2a"}"#;
        for (name, s) in [("defaults", def()), ("defaults + ip", all())] {
            for (what, lines) in [("clean lines", &clean[..]), ("lines with findings", &dirty[..])] {
                let n = 2_000_000 / lines.len();
                let t = std::time::Instant::now();
                let mut bytes = 0;
                let mut changed = 0;
                for _ in 0..n {
                    for l in lines {
                        bytes += l.len();
                        changed += matches!(s.text(std::hint::black_box(l)), Cow::Owned(_)) as usize;
                    }
                }
                let ns = t.elapsed().as_nanos() as f64 / (n * lines.len()) as f64;
                println!("{name:14} {what:20} {ns:6.0} ns/line  ({:.0} bytes avg, {:.2} ns/byte, {changed} changed)", bytes as f64 / (n * lines.len()) as f64, ns * (n * lines.len()) as f64 / bytes as f64);
            }
            let t = std::time::Instant::now();
            for _ in 0..2_000_000 {
                std::hint::black_box(s.json(std::hint::black_box(attrs)));
            }
            println!("{name:14} {:20} {:6.0} ns/object ({} bytes)", "clean attrs JSON", t.elapsed().as_nanos() as f64 / 2e6, attrs.len());
        }
    }
}
