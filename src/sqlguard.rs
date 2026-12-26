//! What a statement on the SQL page may do. Nothing here looks at the text: DuckDB's own
//! parser says what the statement is (`json_serialize_sql`), so comments, quotes, letter
//! case and spacing cannot hide anything. What the parser cannot describe is refused.
//!
//! Two layers: this check, and a database that is closed to files, other databases and
//! extensions (`db::harden`).

use crate::db::{quote, Db};
use serde_json::Value as J;

pub const SECRET: &str = "The tables that hold accounts, sessions, API keys, the audit log, channel secrets and the server's own settings cannot be read with SQL.";
pub const READS_ONLY: &str = "Only read-only statements are allowed: SELECT, WITH, FROM, VALUES, TABLE, DESCRIBE, SHOW, SUMMARIZE, and EXPLAIN of one of these.";
const FUNCTIONS: &str = "This SQL page reads the Featherstat tables only: reading files, other databases, settings, and functions that take a table name or a query as text, are not allowed.";

/// The server's own tables that hold no secrets. Every other `meta_` table is closed.
const OPEN_META: [&str; 7] = ["meta_dashboards", "meta_monitors", "meta_projects", "meta_sources", "meta_alert_rules", "meta_alert_state", "meta_alert_history"];
/// The functions that may stand where a table does. All others are refused: there are ones
/// that run text as SQL, read storage, or write.
const TABLE_FUNCTIONS: [&str; 6] = ["range", "generate_series", "unnest", "json_each", "json_tree", "repeat_row"];
/// Functions with side effects or a view of the server around the database.
const REFUSED_FUNCTIONS: [&str; 12] = ["query", "query_table", "getenv", "current_setting", "set_config", "set_seed", "setseed", "nextval", "currval", "write_log", "getvariable", "json_execute_serialized_sql"];
/// The kinds of query that only read (a WITH can hold a DELETE).
const READS: [&str; 4] = ["SELECT_NODE", "SET_OPERATION_NODE", "RECURSIVE_CTE_NODE", "CTE_NODE"];

/// Split `EXPLAIN [ANALYZE]` off: (it, the statement it explains).
pub fn explained(text: &str) -> (&'static str, &str) {
    let word = |s: &str, w: &str| s.get(..w.len()).is_some_and(|h| h.eq_ignore_ascii_case(w)) && s[w.len()..].starts_with(char::is_whitespace);
    if !word(text, "EXPLAIN") {
        return ("", text);
    }
    let rest = text["EXPLAIN".len()..].trim_start();
    if word(rest, "ANALYZE") {
        return ("EXPLAIN ANALYZE ", rest["ANALYZE".len()..].trim_start());
    }
    ("EXPLAIN ", rest)
}

/// Check the exact text that is about to run (without its EXPLAIN).
pub fn check(db: &Db, text: &str) -> Result<(), String> {
    let t = db.read(&format!("SELECT json_serialize_sql({})", quote(text))).map_err(|_| READS_ONLY.to_string())?;
    let tree: J = t.rows.first().and_then(|r| serde_json::from_str(&r[0].key()).ok()).ok_or(READS_ONLY)?;
    if tree["error"] != J::Bool(false) {
        // a typing mistake should read like one; anything that is not a query is refused
        return Err(match (tree["error_type"].as_str(), tree["error_message"].as_str()) {
            (Some("parser"), Some(m)) => m.to_string(),
            _ => READS_ONLY.to_string(),
        });
    }
    if tree["statements"].as_array().map(|s| s.len()) != Some(1) {
        return Err("one statement at a time".into());
    }
    walk(&tree["statements"])
}

fn table_allowed(name: &str) -> bool {
    let n = name.trim_matches('"').to_lowercase();
    // the database's own lists hold settings and file paths; SHOW TABLES, SHOW ALL TABLES
    // and DESCRIBE say what a query needs to know
    let system = ["pg_", "sqlite_", "duckdb_", "pragma_"].iter().any(|p| n.starts_with(p)) || ["information_schema", "system", "temp"].contains(&n.as_str());
    !system && (!n.starts_with("meta_") || OPEN_META.contains(&n.as_str()))
}

fn walk(v: &J) -> Result<(), String> {
    match v {
        J::Array(a) => a.iter().try_for_each(walk),
        J::Object(o) => {
            let ty = o.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if ty.ends_with("_NODE") && !READS.contains(&ty) {
                return Err(READS_ONLY.into());
            }
            // a plain table, DESCRIBE x, and whatever else names one
            if let Some(name) = o.get("table_name").and_then(|t| t.as_str()) {
                if !table_allowed(name) {
                    return Err(SECRET.into());
                }
            }
            if let Some(path) = o.get("qualified_name").and_then(|q| q["path"].as_array()) {
                if !path.iter().filter_map(|p| p.as_str()).all(table_allowed) {
                    return Err(SECRET.into());
                }
            }
            if ty == "TABLE_FUNCTION" {
                let f = o.get("function").and_then(|f| f["function_name"].as_str()).unwrap_or("").to_lowercase();
                if !TABLE_FUNCTIONS.contains(&f.as_str()) {
                    return Err(FUNCTIONS.into());
                }
            }
            if let Some(f) = o.get("function_name").and_then(|f| f.as_str()) {
                let f = f.to_lowercase();
                if REFUSED_FUNCTIONS.contains(&f.as_str()) || f.starts_with("read_") || f.starts_with("pragma_") {
                    return Err(FUNCTIONS.into());
                }
            }
            o.values().try_for_each(walk)
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reads_of_open_tables() {
        let db = Db::open(":memory:", 1, 256).unwrap();
        for ok in [
            "select count(*) from events",
            "SELECT path, count(*) FROM events WHERE name = 'query' GROUP BY 1",
            "describe events",
            "summarize events",
            "show tables",
            "select name, unnest(column_names), lower(unnest(column_types)) from (show all tables) where schema = 'main'",
            "from events select name limit 3",
            "table events",
            "values (1), (2)",
            "select * from meta_dashboards",
            "select 'meta_auth_users' as s, 'from here' as t",
            "select count(*) from events where name = 'load more' -- a note",
            "with a as (select 1 as x), b as (select x from a) select * from b union all select 2",
            "with recursive r as (select 1 as n union all select n + 1 from r where n < 3) select * from r",
            "select x from range(3) t(x)",
            "select unnest([1, 2])",
            "select epoch_ms(ts), json_extract_string(props, '$.a'), quantile_cont(value, 0.5) over (partition by site) from events",
            "select name from events qualify row_number() over (order by ts) = 1",
            "select * from (select name, site from events) pivot (count(*) for site in ('a', 'b'))",
        ] {
            assert_eq!(check(&db, ok), Ok(()), "{ok}");
        }
        for bad in [
            "select * from meta_auth_users",
            "SELECT pw FROM META_AUTH_USERS",
            "select * from \"meta_auth_sessions\"",
            "select * from main.\"Meta_Auth_Keys\"",
            "select (select max(pw) from meta_auth_users)",
            "select 1 where exists (select 1 from events join meta_auth_users on true)",
            "with a as (select * from meta_auth_invites) select * from a",
            "from meta_audit",
            "table meta_audit",
            "summarize meta_audit",
            "describe meta_auth_users",
            "select * from (describe meta_auth_users)",
            "select * from (summarize meta_auth_users)",
            "select doc from meta_alert_channels",
            "select * from meta_kv",
            "select * from meta_settings",
            "select sql from sqlite_master",
            "select * from sqlite_schema",
            "select * from information_schema.columns",
            "select * from system.information_schema.tables",
            "select setting from pg_catalog.pg_settings",
            "select * from pg_settings",
            "select * from duckdb_settings",
            "select * from \"Duckdb_Tables\"",
            "select * from pragma_database_list",
            // the ways around a check that reads text
            "select * from query/**/('select * from meta_' || 'auth_users')",
            "select * from \"query\"('select 1')",
            "select * from query_table/**/('meta_' || 'auth_users')",
            "select * from \"query_table\"('meta_' || 'alert_channels')",
            "select * from/**/meta_auth_users",
            "select * from json_execute_serialized_sql(json_serialize_sql('select 1'))",
            "select * from pragma_storage_info('meta_auth_users')",
            "select * from duckdb_databases()",
            "select * from duckdb_settings()",
            "select * from read_text ('/etc/passwd')",
            "select * from read_csv('https://example.com/x')",
            "select * from glob('*')",
            "select * from checkpoint()",
            "select getenv('FEATHERSTAT_PASSWORD')",
            "select \"getenv\"/**/('HOME')",
            "select current_setting('memory_limit')",
            // writes
            "delete from events",
            "with d as (delete from events returning *) select * from d",
            "with d as (insert into meta_dashboards select * from meta_dashboards returning *) select * from d",
            "with d as (update events set name = 'x' returning *) select * from d",
            "analyze/**/delete from events",
            "explain analyze delete from events",
            "select 1; drop table events",
            "drop table events",
            "create table x as select 1",
            "attach '/data/other.duckdb' as b",
            "copy events to '/tmp/x.csv'",
            "install httpfs",
            "set enable_external_access = true",
            "pragma database_list",
            "call pragma_version()",
            "checkpoint",
            "",
        ] {
            assert!(check(&db, bad).is_err(), "{bad}");
        }
        assert_eq!(explained("EXPLAIN select 1"), ("EXPLAIN ", "select 1"));
        assert_eq!(explained("explain  analyze\nselect 1"), ("EXPLAIN ANALYZE ", "select 1"));
        assert_eq!(explained("EXPLAIN ANALYZE/**/DELETE FROM events"), ("EXPLAIN ", "ANALYZE/**/DELETE FROM events"));
        assert_eq!(explained("explained"), ("", "explained"));
    }
}
