//! The filter language (docs/API.md §2): parse to an AST, render to SQL for
//! a dataset, list the fields used (for rollup matching), and evaluate
//! against an in-memory row (for the live tail).

use crate::db::quote;
use crate::schema::{Dataset, FType};
use anyhow::{anyhow, bail, Result};
use serde_json::Value as J;

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    True,
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Not(Box<Expr>),
    /// field is one of the values (exact)
    In(String, Vec<String>),
    /// field matches a `*` wildcard pattern
    Like(String, String),
    Cmp(String, &'static str, f64),
    Exists(String),
    Text(String),
    /// (f1, f2) is one of the tuples — produced by the engine for top-N groups
    Tuples(Vec<String>, Vec<Vec<String>>),
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    LParen,
    RParen,
    Minus,
    Word(String, bool), // text, was quoted
    Colon,
}

fn lex(s: &str) -> Result<Vec<Tok>> {
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '(' {
            out.push(Tok::LParen);
            i += 1;
        } else if c == ')' {
            out.push(Tok::RParen);
            i += 1;
        } else if c == ':' {
            out.push(Tok::Colon);
            i += 1;
        } else if c == '-' && matches!(out.last(), None | Some(Tok::LParen) | Some(Tok::Word(..)) | Some(Tok::RParen) | Some(Tok::Minus))
            && i + 1 < cs.len()
            && !cs[i + 1].is_whitespace()
            && (i == 0 || cs[i - 1].is_whitespace() || cs[i - 1] == '(')
        {
            out.push(Tok::Minus);
            i += 1;
        } else if c == '"' {
            let mut w = String::new();
            i += 1;
            while i < cs.len() && cs[i] != '"' {
                if cs[i] == '\\' && i + 1 < cs.len() {
                    i += 1;
                }
                w.push(cs[i]);
                i += 1;
            }
            if i >= cs.len() {
                bail!("unterminated quote in filter");
            }
            i += 1;
            out.push(Tok::Word(w, true));
        } else {
            let mut w = String::new();
            while i < cs.len() && !cs[i].is_whitespace() && cs[i] != '(' && cs[i] != ')' && cs[i] != '"' {
                // a colon ends a field name only the first time in a word
                if cs[i] == ':' && !w.is_empty() && !matches!(out.last(), Some(Tok::Colon)) && is_field_name(&w) {
                    break;
                }
                w.push(cs[i]);
                i += 1;
            }
            out.push(Tok::Word(w, false));
        }
    }
    Ok(out)
}

fn is_field_name(w: &str) -> bool {
    !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
}

struct P {
    t: Vec<Tok>,
    i: usize,
}

impl P {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Some(Tok::Word(w, false)) if w == kw)
    }
    fn or(&mut self) -> Result<Expr> {
        let mut v = vec![self.and()?];
        while self.is_kw("OR") {
            self.i += 1;
            v.push(self.and()?);
        }
        Ok(if v.len() == 1 { v.pop().unwrap() } else { Expr::Or(v) })
    }
    fn and(&mut self) -> Result<Expr> {
        let mut v = vec![self.unary()?];
        loop {
            if self.is_kw("AND") {
                self.i += 1;
                v.push(self.unary()?);
            } else if matches!(self.peek(), Some(Tok::RParen) | None) || self.is_kw("OR") {
                break;
            } else {
                v.push(self.unary()?);
            }
        }
        Ok(if v.len() == 1 { v.pop().unwrap() } else { Expr::And(v) })
    }
    fn unary(&mut self) -> Result<Expr> {
        match self.peek() {
            Some(Tok::Minus) => {
                self.i += 1;
                Ok(Expr::Not(Box::new(self.unary()?)))
            }
            Some(Tok::Word(w, false)) if w == "NOT" => {
                self.i += 1;
                Ok(Expr::Not(Box::new(self.unary()?)))
            }
            Some(Tok::LParen) => {
                self.i += 1;
                let e = self.or()?;
                if !matches!(self.peek(), Some(Tok::RParen)) {
                    bail!("missing ) in filter");
                }
                self.i += 1;
                Ok(e)
            }
            Some(Tok::Word(w, quoted)) => {
                let (w, quoted) = (w.clone(), *quoted);
                self.i += 1;
                if !quoted && matches!(self.peek(), Some(Tok::Colon)) && is_field_name(&w) {
                    self.i += 1;
                    // `project:` is what people call the `site` field
                    self.value(if w == "project" { "site".to_string() } else { w })
                } else {
                    Ok(Expr::Text(w))
                }
            }
            Some(Tok::Colon) => bail!("unexpected : in filter"),
            Some(Tok::RParen) => bail!("unexpected ) in filter"),
            None => bail!("filter ends unexpectedly"),
        }
    }
    fn value(&mut self, field: String) -> Result<Expr> {
        match self.peek().cloned() {
            Some(Tok::LParen) => {
                self.i += 1;
                let mut vals = Vec::new();
                loop {
                    match self.peek().cloned() {
                        Some(Tok::Word(w, false)) if w == "OR" => self.i += 1,
                        Some(Tok::Word(w, _)) => {
                            vals.push(w);
                            self.i += 1;
                        }
                        Some(Tok::RParen) => {
                            self.i += 1;
                            break;
                        }
                        _ => bail!("bad value list for {field}"),
                    }
                }
                let (wild, exact): (Vec<String>, Vec<String>) = vals.into_iter().partition(|v| v.contains('*'));
                let mut parts: Vec<Expr> = wild.into_iter().map(|w| Expr::Like(field.clone(), w)).collect();
                if !exact.is_empty() {
                    parts.push(Expr::In(field.clone(), exact));
                }
                Ok(if parts.len() == 1 { parts.pop().unwrap() } else { Expr::Or(parts) })
            }
            Some(Tok::Word(w, quoted)) => {
                self.i += 1;
                if quoted {
                    return Ok(Expr::In(field, vec![w]));
                }
                if w == "*" {
                    return Ok(Expr::Exists(field));
                }
                for op in [">=", "<=", ">", "<"] {
                    if let Some(rest) = w.strip_prefix(op) {
                        if let Ok(n) = rest.parse::<f64>() {
                            return Ok(Expr::Cmp(field, op, n));
                        }
                    }
                }
                if w.contains('*') {
                    Ok(Expr::Like(field, w))
                } else {
                    Ok(Expr::In(field, vec![w]))
                }
            }
            // `field:` with nothing after it: the empty value
            _ => Ok(Expr::In(field, vec![String::new()])),
        }
    }
}

pub fn parse(s: &str) -> Result<Expr> {
    let toks = lex(s)?;
    if toks.is_empty() {
        return Ok(Expr::True);
    }
    let mut p = P { t: toks, i: 0 };
    let e = p.or()?;
    if p.i < p.t.len() {
        bail!("could not parse filter near token {}", p.i + 1);
    }
    Ok(e)
}

pub fn and(a: Expr, b: Expr) -> Expr {
    match (a, b) {
        (Expr::True, x) | (x, Expr::True) => x,
        (Expr::And(mut x), Expr::And(y)) => {
            x.extend(y);
            Expr::And(x)
        }
        (Expr::And(mut x), y) => {
            x.push(y);
            Expr::And(x)
        }
        (x, y) => Expr::And(vec![x, y]),
    }
}

/// How a field name becomes a SQL expression, and its type.
pub fn resolve(ds: &Dataset, field: &str) -> Result<(String, FType)> {
    if let Some(f) = ds.field(field) {
        if f.ty == FType::Json {
            bail!("{field} is a JSON column; use {field}.<key>");
        }
        return Ok((f.name.to_string(), f.ty));
    }
    if field == "ts" {
        return Ok(("ts".into(), FType::Num));
    }
    if let (Some(j), Some((prefix, key))) = (ds.json_field, field.split_once('.')) {
        if prefix == j && !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-') {
            return Ok((format!("json_extract_string({j}, '$.\"{}\"')", key.replace('.', "\".\"")), FType::Json));
        }
    }
    Err(anyhow!("unknown field '{field}' in dataset {}", ds.name))
}

fn like_pattern(p: &str) -> String {
    let mut out = String::new();
    for c in p.chars() {
        match c {
            '*' => out.push('%'),
            '%' | '_' | '\\' => {
                out.push('\\');
                out.push(c)
            }
            c => out.push(c),
        }
    }
    out
}

fn literal(ty: FType, v: &str) -> Result<String> {
    match ty {
        FType::Num | FType::Id => {
            if v.is_empty() {
                return Ok("NULL".into());
            }
            // 64-bit ids do not survive a trip through a float
            if let Ok(i) = v.parse::<i64>() {
                return Ok(i.to_string());
            }
            let n: f64 = v.parse().map_err(|_| anyhow!("'{v}' is not a number"))?;
            Ok(if n.fract() == 0.0 { format!("{}", n as i64) } else { format!("{n}") })
        }
        _ => Ok(quote(v)),
    }
}

impl Expr {
    pub fn fields(&self, out: &mut Vec<String>) {
        match self {
            Expr::True => {}
            Expr::And(v) | Expr::Or(v) => v.iter().for_each(|e| e.fields(out)),
            Expr::Not(e) => e.fields(out),
            Expr::In(f, _) | Expr::Like(f, _) | Expr::Cmp(f, _, _) | Expr::Exists(f) => out.push(f.clone()),
            Expr::Text(_) => out.push("\u{0}text".into()),
            Expr::Tuples(fs, _) => out.extend(fs.iter().cloned()),
        }
    }

    /// Fields the filter holds to exactly one value (top-level `field:value` terms).
    pub fn pinned(&self, out: &mut Vec<String>) {
        match self {
            Expr::And(v) => v.iter().for_each(|e| e.pinned(out)),
            Expr::In(f, vals) if vals.len() == 1 => out.push(f.clone()),
            Expr::Tuples(fs, tuples) if tuples.len() == 1 => out.extend(fs.iter().cloned()),
            _ => {}
        }
    }

    pub fn sql(&self, ds: &Dataset) -> Result<String> {
        Ok(match self {
            Expr::True => "TRUE".into(),
            Expr::And(v) => format!("({})", v.iter().map(|e| e.sql(ds)).collect::<Result<Vec<_>>>()?.join(" AND ")),
            Expr::Or(v) => format!("({})", v.iter().map(|e| e.sql(ds)).collect::<Result<Vec<_>>>()?.join(" OR ")),
            Expr::Not(e) => format!("(NOT coalesce({}, FALSE))", e.sql(ds)?),
            Expr::In(f, vals) => {
                let (col, ty) = resolve(ds, f)?;
                if vals.len() == 1 && vals[0].is_empty() && !matches!(ty, FType::Num | FType::Id) {
                    format!("coalesce({col}, '') = ''")
                } else if vals.len() == 1 {
                    format!("{col} = {}", literal(ty, &vals[0])?)
                } else {
                    format!("{col} IN ({})", vals.iter().map(|v| literal(ty, v)).collect::<Result<Vec<_>>>()?.join(", "))
                }
            }
            Expr::Like(f, pat) => {
                let (col, ty) = resolve(ds, f)?;
                let col = if matches!(ty, FType::Num | FType::Id) { format!("CAST({col} AS VARCHAR)") } else { col };
                let body = pat.trim_matches('*');
                if !body.contains('*') && !body.is_empty() {
                    match (pat.starts_with('*'), pat.ends_with('*')) {
                        (false, true) => format!("starts_with({col}, {})", quote(body)),
                        (true, false) => format!("ends_with({col}, {})", quote(body)),
                        (true, true) => format!("contains({col}, {})", quote(body)),
                        _ => format!("{col} = {}", quote(body)),
                    }
                } else {
                    format!("{col} LIKE {} ESCAPE '\\'", quote(&like_pattern(pat)))
                }
            }
            Expr::Cmp(f, op, n) => {
                let (col, ty) = resolve(ds, f)?;
                match ty {
                    FType::Num | FType::Id => format!("{col} {op} {n}"),
                    _ => format!("TRY_CAST({col} AS DOUBLE) {op} {n}"),
                }
            }
            Expr::Exists(f) => {
                let (col, ty) = resolve(ds, f)?;
                match ty {
                    FType::Num | FType::Id => format!("{col} IS NOT NULL"),
                    _ => format!("coalesce({col}, '') <> ''"),
                }
            }
            Expr::Text(t) => format!("contains(lower({}), {})", ds.text_field, quote(&t.to_lowercase())),
            Expr::Tuples(fs, tuples) => {
                if tuples.is_empty() {
                    return Ok("FALSE".into());
                }
                let cols: Vec<(String, FType)> = fs.iter().map(|f| resolve(ds, f)).collect::<Result<_>>()?;
                let lit = |i: usize, v: &str| -> Result<String> {
                    let ty = cols[i].1;
                    if v.is_empty() {
                        Ok(if matches!(ty, FType::Num | FType::Id) { "NULL".into() } else { "''".into() })
                    } else {
                        literal(ty, v)
                    }
                };
                // empty strings and NULLs are one group, so compare through coalesce for text
                let colx = |i: usize| -> String {
                    match cols[i].1 {
                        FType::Num | FType::Id => cols[i].0.clone(),
                        FType::Json => format!("coalesce({}, '')", cols[i].0),
                        _ => cols[i].0.clone(),
                    }
                };
                if fs.len() == 1 {
                    let has_null = matches!(cols[0].1, FType::Num | FType::Id) && tuples.iter().any(|t| t[0].is_empty());
                    let vals: Vec<String> = tuples.iter().filter(|t| !(has_null && t[0].is_empty())).map(|t| lit(0, &t[0])).collect::<Result<_>>()?;
                    let mut s = if vals.is_empty() { "FALSE".to_string() } else { format!("{} IN ({})", colx(0), vals.join(", ")) };
                    if has_null {
                        s = format!("({s} OR {} IS NULL)", cols[0].0);
                    }
                    s
                } else if !tuples.iter().any(|t| (0..fs.len()).any(|i| t[i].is_empty() && cols[i].1 != FType::Str && cols[i].1 != FType::Text)) && cols.iter().all(|c| c.1 != FType::Json) {
                    let rows: Vec<String> = tuples.iter().map(|t| Ok(format!("({})", (0..fs.len()).map(|i| lit(i, &t[i])).collect::<Result<Vec<_>>>()?.join(", ")))).collect::<Result<_>>()?;
                    format!("({}) IN ({})", (0..fs.len()).map(colx).collect::<Vec<_>>().join(", "), rows.join(", "))
                } else {
                    let rows: Vec<String> = tuples
                        .iter()
                        .map(|t| {
                            let parts: Vec<String> = (0..fs.len())
                                .map(|i| {
                                    if t[i].is_empty() && matches!(cols[i].1, FType::Num | FType::Id) {
                                        Ok(format!("{} IS NULL", cols[i].0))
                                    } else {
                                        Ok(format!("{} = {}", colx(i), lit(i, &t[i])?))
                                    }
                                })
                                .collect::<Result<_>>()?;
                            Ok(format!("({})", parts.join(" AND ")))
                        })
                        .collect::<Result<_>>()?;
                    format!("({})", rows.join(" OR "))
                }
            }
        })
    }

    /// Evaluate against a JSON object (live tail). Unknown fields are empty.
    pub fn matches(&self, ds: &Dataset, row: &serde_json::Map<String, J>) -> bool {
        fn get(ds: &Dataset, row: &serde_json::Map<String, J>, f: &str) -> Option<String> {
            let v = match row.get(f) {
                Some(v) => Some(v),
                None => match (ds.json_field, f.split_once('.')) {
                    (Some(j), Some((p, k))) if p == j => row.get(j).and_then(|o| o.get(k)),
                    _ => None,
                },
            }?;
            match v {
                J::Null => None,
                J::String(s) => Some(s.clone()),
                other => Some(other.to_string()),
            }
        }
        fn wild(pat: &str, s: &str) -> bool {
            let parts: Vec<&str> = pat.split('*').collect();
            if parts.len() == 1 {
                return pat == s;
            }
            let mut pos = 0;
            for (i, p) in parts.iter().enumerate() {
                if p.is_empty() {
                    continue;
                }
                if i == 0 {
                    if !s.starts_with(p) {
                        return false;
                    }
                    pos = p.len();
                } else if i == parts.len() - 1 {
                    return s.len() >= pos + p.len() && s.ends_with(p);
                } else {
                    match s[pos..].find(p) {
                        Some(k) => pos += k + p.len(),
                        None => return false,
                    }
                }
            }
            true
        }
        match self {
            Expr::True => true,
            Expr::And(v) => v.iter().all(|e| e.matches(ds, row)),
            Expr::Or(v) => v.iter().any(|e| e.matches(ds, row)),
            Expr::Not(e) => !e.matches(ds, row),
            Expr::In(f, vals) => {
                let v = get(ds, row, f).unwrap_or_default();
                vals.iter().any(|x| *x == v || (x.parse::<f64>().ok().is_some() && x.parse::<f64>().ok() == v.parse::<f64>().ok()))
            }
            Expr::Like(f, p) => wild(p, &get(ds, row, f).unwrap_or_default()),
            Expr::Cmp(f, op, n) => match get(ds, row, f).and_then(|v| v.parse::<f64>().ok()) {
                Some(v) => match *op {
                    ">" => v > *n,
                    ">=" => v >= *n,
                    "<" => v < *n,
                    _ => v <= *n,
                },
                None => false,
            },
            Expr::Exists(f) => get(ds, row, f).map(|v| !v.is_empty()).unwrap_or(false),
            Expr::Text(t) => get(ds, row, ds.text_field).map(|v| v.to_lowercase().contains(&t.to_lowercase())).unwrap_or(false),
            Expr::Tuples(..) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::dataset;

    fn sql(s: &str) -> String {
        parse(s).unwrap().sql(dataset("events").unwrap()).unwrap()
    }

    #[test]
    fn basics() {
        assert_eq!(sql("name:pageview country:IN"), "(name = 'pageview' AND country = 'IN')");
        assert_eq!(sql("country:(IN OR AE)"), "country IN ('IN', 'AE')");
        assert_eq!(sql("-device:bot"), "(NOT coalesce(device = 'bot', FALSE))");
        assert_eq!(sql("NOT device:bot"), "(NOT coalesce(device = 'bot', FALSE))");
        assert_eq!(sql("path:/listing/*"), "starts_with(path, '/listing/')");
        assert_eq!(sql("path:*map*"), "contains(path, 'map')");
        assert_eq!(sql("value:>=500"), "value >= 500");
        assert_eq!(sql("city:\"New York\""), "city = 'New York'");
        assert_eq!(sql("props.plan:pro"), "json_extract_string(props, '$.\"plan\"') = 'pro'");
        assert_eq!(sql("name:signup OR name:login"), "(name = 'signup' OR name = 'login')");
        assert_eq!(sql("user_id:*"), "coalesce(user_id, '') <> ''");
        assert_eq!(sql("timeout"), "contains(lower(name), 'timeout')");
        assert_eq!(sql(""), "TRUE");
        assert_eq!(sql("(name:a OR name:b) country:IN"), "((name = 'a' OR name = 'b') AND country = 'IN')");
        assert_eq!(sql("path:/a/b-c"), "path = '/a/b-c'");
        assert_eq!(sql("referrer_host:t.co"), "referrer_host = 't.co'");
    }

    #[test]
    fn url_values_keep_colons() {
        let ds = dataset("checks").unwrap();
        assert_eq!(parse("url:https://x.io/a").unwrap().sql(ds).unwrap(), "url = 'https://x.io/a'");
    }

    #[test]
    fn rejects_unknown() {
        assert!(parse("nope:1").unwrap().sql(dataset("events").unwrap()).is_err());
        assert!(parse("name:(a").is_err());
    }
}
