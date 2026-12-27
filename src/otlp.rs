//! OTLP/HTTP receiver: `POST /v1/logs`, `/v1/metrics`, `/v1/traces` (docs/OTEL.md).
//!
//! An adapter in front of the existing tables, not a tracing backend: log
//! records become `logs` rows, metric points become `metrics` rows, and spans
//! become `requests` rows (SERVER/CONSUMER → kind=http, CLIENT/PRODUCER →
//! kind=vendor). Nothing here stores spans or adds a column.
//!
//! The messages below are a hand-written subset of the OTLP protobuf schema
//! (tags as in opentelemetry-proto v1): only the fields the mapping reads are
//! declared, so everything else is skipped on the wire without being
//! allocated. The same structs deserialize OTLP/JSON (hex ids, 64-bit integers
//! as strings, enums as integers), so both encodings share one mapping.

use crate::api::St;
use crate::app::{now_ms, App};
use crate::ingest::{Row, Val, LOGS, METRICS, REQUESTS, SPANS};
use crate::journal::Ticket;
use crate::schema::{Ms, MIN};
use ahash::AHashMap;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::DefaultBodyLimit;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use parking_lot::Mutex;
use prost::Message;
use serde_json::{json, Map, Value as J};
use std::borrow::Cow;
use std::sync::Arc;

/// Request bodies (and what a gzip body may inflate to) are capped like `/api/ingest`.
const MAX_BODY: usize = 32 << 20;
/// Bodies above this are decoded off the async threads.
const INLINE_BODY: usize = 64 << 10;
/// Cumulative series remembered for delta conversion.
const MAX_SERIES: usize = 200_000;
const MAX_ATTRS: usize = 64;
const MAX_ATTR_KEY: usize = 128;
/// A histogram point with more buckets than this is not a histogram anyone charts.
const MAX_BUCKETS: usize = 1024;
const MAX_ATTR_VALUE: usize = 4096;
const MAX_STACK: usize = 16_384;

// ------------------------------------------------------------- wire messages

/// Lenient OTLP/JSON field decoders: 64-bit integers arrive as strings or
/// numbers, ids as hex, and `null` stands for the default.
mod de {
    use serde::de::{Deserializer, Error, Visitor};
    use serde::Deserialize;
    use std::fmt;

    pub fn nd<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
        Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
    }

    #[derive(Clone, Copy)]
    pub enum Lax {
        U(u64),
        I(i64),
        F(f64),
        Null,
    }

    impl Lax {
        fn u64(self) -> u64 {
            match self {
                Lax::U(x) => x,
                Lax::I(x) => x.max(0) as u64,
                Lax::F(f) if f.is_finite() && f >= 0.0 => f as u64,
                _ => 0,
            }
        }
        fn i64(self) -> Option<i64> {
            match self {
                Lax::U(x) => Some(x.min(i64::MAX as u64) as i64),
                Lax::I(x) => Some(x),
                Lax::F(f) if f.is_finite() => Some(f as i64),
                Lax::F(_) => Some(0),
                Lax::Null => None,
            }
        }
        fn f64(self) -> Option<f64> {
            match self {
                Lax::U(x) => Some(x as f64),
                Lax::I(x) => Some(x as f64),
                Lax::F(f) => Some(f),
                Lax::Null => None,
            }
        }
    }

    impl<'de> Deserialize<'de> for Lax {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Lax;
                fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                    f.write_str("a number, a numeric string or null")
                }
                fn visit_u64<E: Error>(self, v: u64) -> Result<Lax, E> {
                    Ok(Lax::U(v))
                }
                fn visit_i64<E: Error>(self, v: i64) -> Result<Lax, E> {
                    Ok(Lax::I(v))
                }
                fn visit_f64<E: Error>(self, v: f64) -> Result<Lax, E> {
                    Ok(Lax::F(v))
                }
                fn visit_str<E: Error>(self, s: &str) -> Result<Lax, E> {
                    let s = s.trim();
                    if s.is_empty() {
                        Ok(Lax::Null)
                    } else if let Ok(u) = s.parse::<u64>() {
                        Ok(Lax::U(u))
                    } else if let Ok(i) = s.parse::<i64>() {
                        Ok(Lax::I(i))
                    } else {
                        // also "NaN", "Infinity", "-Infinity"
                        s.parse::<f64>().map(Lax::F).map_err(|_| E::custom(format!("'{s}' is not a number")))
                    }
                }
                fn visit_unit<E: Error>(self) -> Result<Lax, E> {
                    Ok(Lax::Null)
                }
                fn visit_none<E: Error>(self) -> Result<Lax, E> {
                    Ok(Lax::Null)
                }
                fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Lax, D2::Error> {
                    Lax::deserialize(d)
                }
            }
            d.deserialize_any(V)
        }
    }

    pub fn u64s<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        Ok(Lax::deserialize(d)?.u64())
    }
    pub fn opt_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
        Ok(Lax::deserialize(d)?.i64())
    }
    pub fn f64s<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        Ok(Lax::deserialize(d)?.f64().unwrap_or(0.0))
    }
    pub fn opt_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
        Ok(Lax::deserialize(d)?.f64())
    }
    pub fn vec_u64<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u64>, D::Error> {
        Ok(Option::<Vec<Lax>>::deserialize(d)?.unwrap_or_default().into_iter().map(Lax::u64).collect())
    }
    pub fn vec_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<f64>, D::Error> {
        Ok(Option::<Vec<Lax>>::deserialize(d)?.unwrap_or_default().into_iter().map(|x| x.f64().unwrap_or(0.0)).collect())
    }

    /// Enums are integers in OTLP/JSON; the proto names are tolerated too.
    pub fn en<'de, D: Deserializer<'de>>(d: D) -> Result<i32, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = i32;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an enum number")
            }
            fn visit_u64<E: Error>(self, v: u64) -> Result<i32, E> {
                Ok(v.min(i32::MAX as u64) as i32)
            }
            fn visit_i64<E: Error>(self, v: i64) -> Result<i32, E> {
                Ok(v.clamp(0, i32::MAX as i64) as i32)
            }
            fn visit_f64<E: Error>(self, v: f64) -> Result<i32, E> {
                Ok(v as i32)
            }
            fn visit_str<E: Error>(self, s: &str) -> Result<i32, E> {
                Ok(s.parse::<i32>().ok().or_else(|| enum_name(s)).unwrap_or(0))
            }
            fn visit_unit<E: Error>(self) -> Result<i32, E> {
                Ok(0)
            }
        }
        d.deserialize_any(V)
    }

    fn enum_name(s: &str) -> Option<i32> {
        const NAMES: [(&str, i32); 11] = [
            ("SPAN_KIND_INTERNAL", 1),
            ("SPAN_KIND_SERVER", 2),
            ("SPAN_KIND_CLIENT", 3),
            ("SPAN_KIND_PRODUCER", 4),
            ("SPAN_KIND_CONSUMER", 5),
            ("STATUS_CODE_UNSET", 0),
            ("STATUS_CODE_OK", 1),
            ("STATUS_CODE_ERROR", 2),
            ("AGGREGATION_TEMPORALITY_UNSPECIFIED", 0),
            ("AGGREGATION_TEMPORALITY_DELTA", 1),
            ("AGGREGATION_TEMPORALITY_CUMULATIVE", 2),
        ];
        if let Some(rest) = s.strip_prefix("SEVERITY_NUMBER_") {
            let split = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
            let base = match &rest[..split] {
                "TRACE" => 1,
                "DEBUG" => 5,
                "INFO" => 9,
                "WARN" => 13,
                "ERROR" => 17,
                "FATAL" => 21,
                _ => return None,
            };
            let step = rest[split..].parse::<i32>().unwrap_or(1).clamp(1, 4) - 1;
            return Some(base + step);
        }
        NAMES.iter().find(|(n, _)| *n == s).map(|(_, v)| *v)
    }

    /// Trace and span ids are hex in OTLP/JSON. Anything else is treated as absent.
    pub fn hex<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = Option::<String>::deserialize(d)?.unwrap_or_default();
        let b = s.as_bytes();
        if b.len() % 2 != 0 {
            return Ok(Vec::new());
        }
        let nib = |c: u8| (c as char).to_digit(16).map(|x| x as u8);
        Ok(b.chunks(2).map(|p| Some(nib(p[0])? << 4 | nib(p[1])?)).collect::<Option<Vec<u8>>>().unwrap_or_default())
    }

    pub fn opt_b64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        Ok(Option::<String>::deserialize(d)?.map(|s| super::b64_decode(&s)))
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Standard or URL-safe alphabet, padding optional; undecodable characters are skipped.
fn b64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3 + 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// The OTLP messages, cut down to what the mapping reads. A protobuf `oneof`
/// is a set of optional fields on the wire, and that is how they are declared
/// here (it is also how they look in JSON).
pub mod pb {
    use super::de;
    use serde::Deserialize;

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct AnyValue {
        #[prost(string, optional, tag = "1")]
        pub string_value: Option<String>,
        #[prost(bool, optional, tag = "2")]
        pub bool_value: Option<bool>,
        #[prost(int64, optional, tag = "3")]
        #[serde(deserialize_with = "de::opt_i64")]
        pub int_value: Option<i64>,
        #[prost(double, optional, tag = "4")]
        #[serde(deserialize_with = "de::opt_f64")]
        pub double_value: Option<f64>,
        #[prost(message, optional, tag = "5")]
        pub array_value: Option<ArrayValue>,
        #[prost(message, optional, tag = "6")]
        pub kvlist_value: Option<KeyValueList>,
        #[prost(bytes = "vec", optional, tag = "7")]
        #[serde(deserialize_with = "de::opt_b64")]
        pub bytes_value: Option<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct ArrayValue {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub values: Vec<AnyValue>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct KeyValueList {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub values: Vec<KeyValue>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct KeyValue {
        #[prost(string, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub key: String,
        #[prost(message, optional, tag = "2")]
        pub value: Option<AnyValue>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Resource {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub attributes: Vec<KeyValue>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Scope {
        #[prost(string, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub name: String,
    }

    // ---- logs

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct LogsRequest {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub resource_logs: Vec<ResourceLogs>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct ResourceLogs {
        #[prost(message, optional, tag = "1")]
        pub resource: Option<Resource>,
        #[prost(message, repeated, tag = "2")]
        #[serde(deserialize_with = "de::nd")]
        pub scope_logs: Vec<ScopeLogs>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct ScopeLogs {
        #[prost(message, optional, tag = "1")]
        pub scope: Option<Scope>,
        #[prost(message, repeated, tag = "2")]
        #[serde(deserialize_with = "de::nd")]
        pub log_records: Vec<LogRecord>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct LogRecord {
        #[prost(fixed64, tag = "1")]
        #[serde(deserialize_with = "de::u64s")]
        pub time_unix_nano: u64,
        #[prost(fixed64, tag = "11")]
        #[serde(deserialize_with = "de::u64s")]
        pub observed_time_unix_nano: u64,
        #[prost(int32, tag = "2")]
        #[serde(deserialize_with = "de::en")]
        pub severity_number: i32,
        #[prost(string, tag = "3")]
        #[serde(deserialize_with = "de::nd")]
        pub severity_text: String,
        #[prost(message, optional, tag = "5")]
        pub body: Option<AnyValue>,
        #[prost(message, repeated, tag = "6")]
        #[serde(deserialize_with = "de::nd")]
        pub attributes: Vec<KeyValue>,
        #[prost(bytes = "vec", tag = "9")]
        #[serde(deserialize_with = "de::hex")]
        pub trace_id: Vec<u8>,
        #[prost(bytes = "vec", tag = "10")]
        #[serde(deserialize_with = "de::hex")]
        pub span_id: Vec<u8>,
        #[prost(string, tag = "12")]
        #[serde(deserialize_with = "de::nd")]
        pub event_name: String,
    }

    // ---- metrics

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct MetricsRequest {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub resource_metrics: Vec<ResourceMetrics>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct ResourceMetrics {
        #[prost(message, optional, tag = "1")]
        pub resource: Option<Resource>,
        #[prost(message, repeated, tag = "2")]
        #[serde(deserialize_with = "de::nd")]
        pub scope_metrics: Vec<ScopeMetrics>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct ScopeMetrics {
        #[prost(message, optional, tag = "1")]
        pub scope: Option<Scope>,
        #[prost(message, repeated, tag = "2")]
        #[serde(deserialize_with = "de::nd")]
        pub metrics: Vec<Metric>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Metric {
        #[prost(string, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub name: String,
        #[prost(message, optional, tag = "5")]
        pub gauge: Option<Gauge>,
        #[prost(message, optional, tag = "7")]
        pub sum: Option<Sum>,
        #[prost(message, optional, tag = "9")]
        pub histogram: Option<Histogram>,
        #[prost(message, optional, tag = "10")]
        pub exponential_histogram: Option<ExpHistogram>,
        #[prost(message, optional, tag = "11")]
        pub summary: Option<Summary>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Gauge {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub data_points: Vec<NumberPoint>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Sum {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub data_points: Vec<NumberPoint>,
        #[prost(int32, tag = "2")]
        #[serde(deserialize_with = "de::en")]
        pub aggregation_temporality: i32,
        #[prost(bool, tag = "3")]
        #[serde(deserialize_with = "de::nd")]
        pub is_monotonic: bool,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Histogram {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub data_points: Vec<HistogramPoint>,
        #[prost(int32, tag = "2")]
        #[serde(deserialize_with = "de::en")]
        pub aggregation_temporality: i32,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct ExpHistogram {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub data_points: Vec<ExpHistogramPoint>,
        #[prost(int32, tag = "2")]
        #[serde(deserialize_with = "de::en")]
        pub aggregation_temporality: i32,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Summary {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub data_points: Vec<SummaryPoint>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct NumberPoint {
        #[prost(message, repeated, tag = "7")]
        #[serde(deserialize_with = "de::nd")]
        pub attributes: Vec<KeyValue>,
        #[prost(fixed64, tag = "2")]
        #[serde(deserialize_with = "de::u64s")]
        pub start_time_unix_nano: u64,
        #[prost(fixed64, tag = "3")]
        #[serde(deserialize_with = "de::u64s")]
        pub time_unix_nano: u64,
        #[prost(uint32, tag = "8")]
        #[serde(deserialize_with = "de::nd")]
        pub flags: u32,
        #[prost(double, optional, tag = "4")]
        #[serde(deserialize_with = "de::opt_f64")]
        pub as_double: Option<f64>,
        #[prost(sfixed64, optional, tag = "6")]
        #[serde(deserialize_with = "de::opt_i64")]
        pub as_int: Option<i64>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct HistogramPoint {
        #[prost(message, repeated, tag = "9")]
        #[serde(deserialize_with = "de::nd")]
        pub attributes: Vec<KeyValue>,
        #[prost(fixed64, tag = "2")]
        #[serde(deserialize_with = "de::u64s")]
        pub start_time_unix_nano: u64,
        #[prost(fixed64, tag = "3")]
        #[serde(deserialize_with = "de::u64s")]
        pub time_unix_nano: u64,
        #[prost(fixed64, tag = "4")]
        #[serde(deserialize_with = "de::u64s")]
        pub count: u64,
        #[prost(double, optional, tag = "5")]
        #[serde(deserialize_with = "de::opt_f64")]
        pub sum: Option<f64>,
        #[prost(fixed64, repeated, tag = "6")]
        #[serde(deserialize_with = "de::vec_u64")]
        pub bucket_counts: Vec<u64>,
        #[prost(double, repeated, tag = "7")]
        #[serde(deserialize_with = "de::vec_f64")]
        pub explicit_bounds: Vec<f64>,
        #[prost(uint32, tag = "10")]
        #[serde(deserialize_with = "de::nd")]
        pub flags: u32,
        #[prost(double, optional, tag = "11")]
        #[serde(deserialize_with = "de::opt_f64")]
        pub min: Option<f64>,
        #[prost(double, optional, tag = "12")]
        #[serde(deserialize_with = "de::opt_f64")]
        pub max: Option<f64>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct ExpHistogramPoint {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub attributes: Vec<KeyValue>,
        #[prost(fixed64, tag = "2")]
        #[serde(deserialize_with = "de::u64s")]
        pub start_time_unix_nano: u64,
        #[prost(fixed64, tag = "3")]
        #[serde(deserialize_with = "de::u64s")]
        pub time_unix_nano: u64,
        #[prost(fixed64, tag = "4")]
        #[serde(deserialize_with = "de::u64s")]
        pub count: u64,
        #[prost(double, optional, tag = "5")]
        #[serde(deserialize_with = "de::opt_f64")]
        pub sum: Option<f64>,
        #[prost(uint32, tag = "10")]
        #[serde(deserialize_with = "de::nd")]
        pub flags: u32,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct SummaryPoint {
        #[prost(message, repeated, tag = "7")]
        #[serde(deserialize_with = "de::nd")]
        pub attributes: Vec<KeyValue>,
        #[prost(fixed64, tag = "2")]
        #[serde(deserialize_with = "de::u64s")]
        pub start_time_unix_nano: u64,
        #[prost(fixed64, tag = "3")]
        #[serde(deserialize_with = "de::u64s")]
        pub time_unix_nano: u64,
        #[prost(fixed64, tag = "4")]
        #[serde(deserialize_with = "de::u64s")]
        pub count: u64,
        #[prost(double, tag = "5")]
        #[serde(deserialize_with = "de::f64s")]
        pub sum: f64,
        #[prost(message, repeated, tag = "6")]
        #[serde(deserialize_with = "de::nd")]
        pub quantile_values: Vec<Quantile>,
        #[prost(uint32, tag = "8")]
        #[serde(deserialize_with = "de::nd")]
        pub flags: u32,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Quantile {
        #[prost(double, tag = "1")]
        #[serde(deserialize_with = "de::f64s")]
        pub quantile: f64,
        #[prost(double, tag = "2")]
        #[serde(deserialize_with = "de::f64s")]
        pub value: f64,
    }

    // ---- traces

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct TracesRequest {
        #[prost(message, repeated, tag = "1")]
        #[serde(deserialize_with = "de::nd")]
        pub resource_spans: Vec<ResourceSpans>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct ResourceSpans {
        #[prost(message, optional, tag = "1")]
        pub resource: Option<Resource>,
        #[prost(message, repeated, tag = "2")]
        #[serde(deserialize_with = "de::nd")]
        pub scope_spans: Vec<ScopeSpans>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct ScopeSpans {
        #[prost(message, repeated, tag = "2")]
        #[serde(deserialize_with = "de::nd")]
        pub spans: Vec<Span>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Span {
        #[prost(bytes = "vec", tag = "1")]
        #[serde(deserialize_with = "de::hex")]
        pub trace_id: Vec<u8>,
        #[prost(bytes = "vec", tag = "2")]
        #[serde(deserialize_with = "de::hex")]
        pub span_id: Vec<u8>,
        #[prost(bytes = "vec", tag = "4")]
        #[serde(deserialize_with = "de::hex")]
        pub parent_span_id: Vec<u8>,
        #[prost(string, tag = "5")]
        #[serde(deserialize_with = "de::nd")]
        pub name: String,
        #[prost(int32, tag = "6")]
        #[serde(deserialize_with = "de::en")]
        pub kind: i32,
        #[prost(fixed64, tag = "7")]
        #[serde(deserialize_with = "de::u64s")]
        pub start_time_unix_nano: u64,
        #[prost(fixed64, tag = "8")]
        #[serde(deserialize_with = "de::u64s")]
        pub end_time_unix_nano: u64,
        #[prost(message, repeated, tag = "9")]
        #[serde(deserialize_with = "de::nd")]
        pub attributes: Vec<KeyValue>,
        #[prost(message, repeated, tag = "11")]
        #[serde(deserialize_with = "de::nd")]
        pub events: Vec<SpanEvent>,
        #[prost(message, optional, tag = "15")]
        pub status: Option<SpanStatus>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct SpanEvent {
        #[prost(fixed64, tag = "1")]
        #[serde(deserialize_with = "de::u64s")]
        pub time_unix_nano: u64,
        #[prost(string, tag = "2")]
        #[serde(deserialize_with = "de::nd")]
        pub name: String,
        #[prost(message, repeated, tag = "3")]
        #[serde(deserialize_with = "de::nd")]
        pub attributes: Vec<KeyValue>,
    }

    #[derive(Clone, PartialEq, prost::Message, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct SpanStatus {
        #[prost(string, tag = "2")]
        #[serde(deserialize_with = "de::nd")]
        pub message: String,
        #[prost(int32, tag = "3")]
        #[serde(deserialize_with = "de::en")]
        pub code: i32,
    }

    // ---- responses

    /// `Export{Logs,Metrics,Trace}ServiceResponse`: the three are the same on the wire.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ExportResponse {
        #[prost(message, optional, tag = "1")]
        pub partial_success: Option<PartialSuccess>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct PartialSuccess {
        #[prost(int64, tag = "1")]
        pub rejected: i64,
        #[prost(string, tag = "2")]
        pub error_message: String,
    }

    /// `google.rpc.Status`, the body of every 4xx/5xx answer.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Status {
        #[prost(int32, tag = "1")]
        pub code: i32,
        #[prost(string, tag = "2")]
        pub message: String,
    }
}

const KIND_SERVER: i32 = 2;
const KIND_CLIENT: i32 = 3;
const KIND_PRODUCER: i32 = 4;
const KIND_CONSUMER: i32 = 5;
const STATUS_ERROR: i32 = 2;
#[cfg(test)]
const DELTA: i32 = 1;
const CUMULATIVE: i32 = 2;
/// `DataPointFlags.NO_RECORDED_VALUE_MASK`: the series ended; the point carries no value.
const NO_RECORDED_VALUE: u32 = 1;

// ------------------------------------------------------------ value helpers

fn clip(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn any_json(v: &pb::AnyValue, max: usize, depth: usize) -> J {
    if let Some(s) = &v.string_value {
        J::String(clip(s, max).to_string())
    } else if let Some(b) = v.bool_value {
        J::Bool(b)
    } else if let Some(i) = v.int_value {
        J::from(i)
    } else if let Some(f) = v.double_value {
        serde_json::Number::from_f64(f).map(J::Number).unwrap_or_else(|| J::String(f.to_string()))
    } else if let Some(a) = &v.array_value {
        if depth >= 8 {
            return J::Null;
        }
        J::Array(a.values.iter().take(256).map(|x| any_json(x, max, depth + 1)).collect())
    } else if let Some(kv) = &v.kvlist_value {
        if depth >= 8 {
            return J::Null;
        }
        J::Object(kv.values.iter().take(256).map(|x| (x.key.clone(), x.value.as_ref().map(|v| any_json(v, max, depth + 1)).unwrap_or(J::Null))).collect())
    } else if let Some(b) = &v.bytes_value {
        J::String(b64_encode(&b[..b.len().min(max / 4 * 3)]))
    } else {
        J::Null
    }
}

/// A value as text: strings as they are, scalars printed, lists and maps as JSON.
fn any_text(v: &pb::AnyValue) -> Cow<'_, str> {
    if let Some(s) = &v.string_value {
        Cow::Borrowed(s.as_str())
    } else {
        match any_json(v, usize::MAX, 0) {
            J::Null => Cow::Borrowed(""),
            J::String(s) => Cow::Owned(s),
            other => Cow::Owned(other.to_string()),
        }
    }
}

fn any_num(v: &pb::AnyValue) -> Option<f64> {
    let n: Option<f64> = if let Some(i) = v.int_value {
        Some(i as f64)
    } else if let Some(f) = v.double_value {
        Some(f)
    } else {
        v.string_value.as_ref().and_then(|s| s.trim().parse().ok())
    };
    n.filter(|f| f.is_finite())
}

fn hex(b: &[u8]) -> Option<String> {
    if b.is_empty() || b.iter().all(|x| *x == 0) {
        return None;
    }
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(D[(x >> 4) as usize] as char);
        s.push(D[(x & 15) as usize] as char);
    }
    Some(s)
}

/// The free-form JSON column of a row (`attrs`, `tags`). The filter language
/// reads `attrs.http.route` as the path http → route, so dotted OTel keys are
/// stored nested.
#[derive(Default)]
struct Obj {
    map: Map<String, J>,
    n: usize,
}

impl Obj {
    fn put(&mut self, key: &str, val: J) {
        if self.n >= MAX_ATTRS || key.is_empty() || key.len() > MAX_ATTR_KEY || val.is_null() {
            return;
        }
        self.n += 1;
        nest(&mut self.map, key, val, 0);
    }
    fn put_kv(&mut self, kv: &pb::KeyValue, max: usize) {
        if let Some(v) = &kv.value {
            self.put(&kv.key, any_json(v, max, 0));
        }
    }
    fn has(&self, key: &str) -> bool {
        let mut cur = &self.map;
        let mut parts = key.split('.').peekable();
        while let Some(p) = parts.next() {
            match cur.get(p) {
                Some(J::Object(o)) if parts.peek().is_some() => cur = o,
                Some(_) => return parts.peek().is_none(),
                None => return false,
            }
        }
        false
    }
    fn finish(self) -> Val {
        Val::J(if self.map.is_empty() { None } else { Some(J::Object(self.map).to_string()) })
    }
}

fn nest(map: &mut Map<String, J>, key: &str, val: J, depth: usize) {
    let split = if depth < 6 { key.split_once('.').filter(|(h, r)| !h.is_empty() && !r.is_empty()) } else { None };
    match split {
        None => match map.get_mut(key) {
            // `a.b` arrived before `a`: keep both
            Some(J::Object(o)) if !val.is_object() => {
                o.insert("_value".into(), val);
            }
            _ => {
                map.insert(key.to_string(), val);
            }
        },
        Some((head, rest)) => {
            let slot = map.entry(head.to_string()).or_insert_with(|| J::Object(Map::new()));
            if !slot.is_object() {
                let old = slot.take();
                *slot = json!({"_value": old});
            }
            if let J::Object(o) = slot {
                nest(o, rest, val, depth + 1);
            }
        }
    }
}

fn find<'a>(attrs: &'a [pb::KeyValue], key: &str) -> Option<&'a pb::AnyValue> {
    attrs.iter().find(|kv| kv.key == key).and_then(|kv| kv.value.as_ref())
}

/// ns → ms; a missing time, or one from a clock running ahead, becomes now (as `/api/ingest` does).
fn ms(ns: u64, now: Ms) -> Ms {
    let t = (ns / 1_000_000) as Ms;
    if ns == 0 || t <= 0 || t > now + 5 * MIN { now } else { t }
}

// ----------------------------------------------------------------- resource

/// Resource attributes copied into `attrs` of log rows (when present).
const RESOURCE_ATTRS: [&str; 6] = ["service.namespace", "service.version", "deployment.environment.name", "deployment.environment", "k8s.namespace.name", "k8s.pod.name"];

struct Res {
    service: String,
    host: String,
    extra: Vec<(&'static str, J)>,
    /// identity of the resource, for telling apart series of two processes
    hash: u64,
}

fn resource(r: Option<&pb::Resource>) -> Res {
    let attrs: &[pb::KeyValue] = r.map(|r| r.attributes.as_slice()).unwrap_or(&[]);
    let text = |k: &str| find(attrs, k).map(any_text).filter(|s| !s.is_empty());
    let service = text("service.name").map(|s| clip(&s, 64).to_string()).unwrap_or_else(|| "unknown".into());
    let host = ["host.name", "k8s.pod.name", "container.id", "service.instance.id"].iter().find_map(|k| text(k)).map(|s| clip(&s, 128).to_string()).unwrap_or_default();
    let extra = RESOURCE_ATTRS.iter().filter_map(|k| Some((*k, any_json(find(attrs, k)?, 256, 0)))).filter(|(_, v)| v.as_str() != Some(host.as_str())).collect();
    let mut buf = Vec::with_capacity(256);
    let hash = attrs.iter().fold(0u64, |h, kv| h.wrapping_add(attr_hash(kv, &mut buf)));
    Res { service, host, extra, hash }
}

fn attr_hash(kv: &pb::KeyValue, buf: &mut Vec<u8>) -> u64 {
    buf.clear();
    buf.extend_from_slice(kv.key.as_bytes());
    buf.push(0);
    if let Some(v) = &kv.value {
        buf.extend_from_slice(any_text(v).as_bytes());
    }
    xxhash_rust::xxh3::xxh3_64(buf)
}

// --------------------------------------------------------------------- rows

/// What one export turned into.
#[derive(Default)]
pub struct Out {
    pub requests: Vec<Row>,
    pub logs: Vec<Row>,
    pub metrics: Vec<Row>,
    pub spans: Vec<Row>,
    /// spans / data points / log records that could not be used
    pub rejected: i64,
    pub why: &'static str,
}

impl Out {
    fn reject(&mut self, why: &'static str) {
        self.rejected += 1;
        self.why = why;
    }
}

fn log_row(ts: Ms, res: &Res, level: &'static str, message: &str, attrs: Obj) -> Row {
    Row { ts, v: vec![Val::S(res.service.clone()), Val::S(res.host.clone()), Val::S(level.into()), Val::S(clip(message, 8192).to_string()), attrs.finish()] }
}

fn metric_row(ts: Ms, name: String, res: &Res, value: f64, tags: &Val) -> Row {
    Row { ts, v: vec![Val::S(name), Val::S(res.host.clone()), Val::S(res.service.clone()), Val::N(Some(value)), tags.clone()] }
}

#[allow(clippy::too_many_arguments)]
fn request_row(ts: Ms, res: &Res, kind: &'static str, method: &str, route: &str, status: i64, duration_ms: f64, bytes: Option<f64>) -> Row {
    let class = match status / 100 {
        1 => "1xx",
        2 => "2xx",
        3 => "3xx",
        4 => "4xx",
        5 => "5xx",
        _ => "other",
    };
    Row {
        ts,
        v: vec![
            Val::S(res.service.clone()),
            Val::S(res.host.clone()),
            Val::S(kind.into()),
            Val::S(clip(method, 16).to_string()),
            Val::S(clip(route, 256).to_string()),
            Val::N(Some(status as f64)),
            Val::S(class.into()),
            Val::N(Some(duration_ms)),
            Val::N(bytes),
        ],
    }
}

/// The span itself, for the trace view. None: it does not say which trace it belongs to.
fn span_row(sp: &pb::Span, res: &Res, now: Ms) -> Option<Row> {
    let (trace, span) = (hex(&sp.trace_id)?, hex(&sp.span_id)?);
    let parent = hex(&sp.parent_span_id).unwrap_or_default();
    let kind = match sp.kind {
        KIND_SERVER => "server",
        KIND_CLIENT => "client",
        KIND_PRODUCER => "producer",
        KIND_CONSUMER => "consumer",
        _ => "internal",
    };
    let entry = match sp.kind {
        _ if parent.is_empty() => "root",
        KIND_SERVER | KIND_CONSUMER => "service",
        _ => "",
    };
    let (code, message) = sp.status.as_ref().map(|s| (s.code, s.message.as_str())).unwrap_or((0, ""));
    // (a server that answered 5xx failed, also when its instrumentation leaves the status unset)
    let http = || sp.attributes.iter().find(|kv| kv.key == "http.response.status_code" || kv.key == "http.status_code").and_then(|kv| kv.value.as_ref()?.int_value);
    let failed = code == STATUS_ERROR || (code == 0 && sp.kind == KIND_SERVER && http().is_some_and(|c| c >= 500));
    let mut a = Obj::default();
    for kv in &sp.attributes {
        a.put_kv(kv, MAX_ATTR_VALUE);
    }
    for (k, v) in &res.extra {
        if !a.has(k) {
            a.put(k, v.clone());
        }
    }
    let ts = ms(sp.start_time_unix_nano, now);
    Some(Row {
        ts,
        v: vec![
            Val::S(res.service.clone()),
            Val::S(res.host.clone()),
            Val::S(clip(&sp.name, 256).to_string()),
            Val::S(kind.into()),
            Val::S(if failed { "error" } else { "ok" }.into()),
            Val::S(entry.into()),
            Val::N(Some(sp.end_time_unix_nano.saturating_sub(sp.start_time_unix_nano) as f64 / 1e6)),
            Val::S(trace),
            Val::S(span),
            Val::S(parent),
            Val::N(Some((sp.start_time_unix_nano / 1000 % 1000) as f64)),
            Val::S(clip(message, 1024).to_string()),
            a.finish(),
        ],
    })
}

/// Whether a trace belongs to the stored share. Decided by its id alone, so every service
/// (and every server) keeps or leaves out the same traces, whole.
pub fn sampled(trace_id: &str, pct: f64) -> bool {
    pct >= 100.0 || ((xxhash_rust::xxh3::xxh3_64(trace_id.as_bytes()) % 10_000) as f64) < pct * 100.0
}

// --------------------------------------------------------------------- logs

fn level_of(number: i32, text: &str) -> &'static str {
    match number {
        1..=8 => "debug",
        9..=12 => "info",
        13..=16 => "warn",
        17..=24 => "error",
        _ => match text.to_ascii_lowercase().as_str() {
            "trace" | "debug" | "verbose" => "debug",
            "warn" | "warning" => "warn",
            "error" | "err" | "fatal" | "critical" | "crit" | "alert" | "emergency" | "emerg" | "panic" => "error",
            _ => "info",
        },
    }
}

pub fn map_logs(req: &pb::LogsRequest, now: Ms, out: &mut Out) {
    for rl in &req.resource_logs {
        let res = resource(rl.resource.as_ref());
        for sl in &rl.scope_logs {
            let scope = sl.scope.as_ref().map(|s| s.name.as_str()).unwrap_or("");
            out.logs.reserve(sl.log_records.len());
            for r in &sl.log_records {
                let ts = ms(if r.time_unix_nano != 0 { r.time_unix_nano } else { r.observed_time_unix_nano }, now);
                let level = level_of(r.severity_number, &r.severity_text);
                let body = r.body.as_ref().map(any_text).unwrap_or_default();
                let mut a = Obj::default();
                for kv in &r.attributes {
                    a.put_kv(kv, MAX_ATTR_VALUE);
                }
                // what the four levels cannot say (TRACE, FATAL, CRITICAL …) is kept
                let st = r.severity_text.to_ascii_lowercase();
                if !st.is_empty() && st != level && !matches!((level, st.as_str()), ("warn", "warning") | ("info", "information")) {
                    a.put("severity", J::String(clip(&r.severity_text, 32).to_string()));
                }
                if !r.event_name.is_empty() {
                    a.put("event_name", J::String(clip(&r.event_name, 256).to_string()));
                }
                if !scope.is_empty() {
                    a.put("scope", J::String(clip(scope, 256).to_string()));
                }
                if let Some(t) = hex(&r.trace_id) {
                    a.put("trace_id", J::String(t));
                }
                if let Some(s) = hex(&r.span_id) {
                    a.put("span_id", J::String(s));
                }
                for (k, v) in &res.extra {
                    if !a.has(k) {
                        a.put(k, v.clone());
                    }
                }
                let message = if body.is_empty() { r.event_name.as_str() } else { body.as_ref() };
                out.logs.push(log_row(ts, &res, level, message, a));
            }
        }
    }
}

// ------------------------------------------------------------------ metrics

struct Cum {
    start: u64,
    time: u64,
    sum: f64,
    count: u64,
    buckets: Vec<u64>,
    seen: Ms,
}

enum Step {
    /// the increase since the previous point: (count, sum, buckets)
    Delta(u64, f64, Vec<u64>),
    /// nothing to report: the first point of a series that was already running, or a repeat
    Skip,
    /// the series table is full
    Full,
}

/// The last cumulative value of every series, so that cumulative counters and
/// histograms can be stored as per-interval increases (`sum` over any time
/// range is then the increase in that range).
pub struct Deltas {
    /// A series whose own start time is at or after this is new: its first point is all increase.
    since_ns: u64,
    map: AHashMap<u64, Cum>,
    pruned: Ms,
}

impl Deltas {
    pub fn new(since_ns: u64) -> Deltas {
        Deltas { since_ns, map: AHashMap::new(), pruned: 0 }
    }

    /// `by_value`: a drop of `sum` is a reset (counters); otherwise a drop of `count` or of a bucket is.
    #[allow(clippy::too_many_arguments)]
    fn step(&mut self, key: u64, start: u64, time: u64, count: u64, sum: f64, buckets: &[u64], by_value: bool, now: Ms) -> Step {
        if let Some(e) = self.map.get_mut(&key) {
            e.seen = now;
            if time != 0 && time <= e.time {
                return Step::Skip;
            }
            let restarted = start != 0 && e.start != 0 && start > e.start;
            let dropped = if by_value { sum < e.sum } else { count < e.count || buckets.len() != e.buckets.len() || buckets.iter().zip(&e.buckets).any(|(a, b)| a < b) };
            let d = if restarted || dropped {
                // the counter started again from zero: everything it holds is new
                Step::Delta(count, sum, buckets.to_vec())
            } else {
                Step::Delta(count - e.count, sum - e.sum, buckets.iter().zip(&e.buckets).map(|(a, b)| a - b).collect())
            };
            e.start = start;
            e.time = time;
            e.sum = sum;
            e.count = count;
            e.buckets.clear();
            e.buckets.extend_from_slice(buckets);
            return d;
        }
        if self.map.len() >= MAX_SERIES {
            if now - self.pruned > MIN {
                self.pruned = now;
                self.map.retain(|_, e| now - e.seen < 30 * MIN);
            }
            if self.map.len() >= MAX_SERIES {
                return Step::Full;
            }
        }
        self.map.insert(key, Cum { start, time, sum, count, buckets: buckets.to_vec(), seen: now });
        // A series that began after this server did was seen from its start. One that was
        // already running (or does not say) only sets the baseline: its total is not an increase.
        if start != 0 && start >= self.since_ns { Step::Delta(count, sum, buckets.to_vec()) } else { Step::Skip }
    }
}

static DELTAS: crate::app::PerApp<DeltaCell> = crate::app::PerApp::new();

/// "Series that began after this server did" is measured from when the database was opened.
struct DeltaCell(Mutex<Deltas>);
impl Default for DeltaCell {
    fn default() -> Self {
        DeltaCell(Mutex::new(Deltas::new(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0))))
    }
}

/// Quantile `q` of an explicit-bucket histogram, interpolating linearly inside
/// the bucket it falls in (what Prometheus' `histogram_quantile` does). `min`
/// and `max`, when the point has them, bound the open-ended first and last buckets.
pub fn hist_quantile(q: f64, bounds: &[f64], counts: &[u64], min: Option<f64>, max: Option<f64>) -> Option<f64> {
    if counts.len() != bounds.len() + 1 {
        return None;
    }
    let total: u64 = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let rank = q.clamp(0.0, 1.0) * total as f64;
    let mut below = 0u64;
    for (i, c) in counts.iter().enumerate() {
        if *c == 0 || ((below + c) as f64) < rank {
            below += c;
            continue;
        }
        let mut lo = if i > 0 { bounds[i - 1] } else { min.unwrap_or_else(|| bounds.first().map(|b| b.min(0.0)).unwrap_or(0.0)) };
        let mut hi = if i < bounds.len() { bounds[i] } else { max.unwrap_or(lo) };
        if let Some(m) = min {
            lo = lo.max(m.min(hi));
        }
        if let Some(m) = max {
            hi = hi.min(m.max(lo));
        }
        let v = lo + (hi - lo).max(0.0) * ((rank - below as f64) / *c as f64).clamp(0.0, 1.0);
        return v.is_finite().then_some(v);
    }
    None
}

struct Series<'a> {
    res: &'a Res,
    name: &'a str,
    /// resource + scope + metric name
    base: u64,
}

impl Series<'_> {
    fn key(&self, attrs: &[pb::KeyValue], buf: &mut Vec<u8>) -> u64 {
        let a = attrs.iter().fold(0u64, |h, kv| h.wrapping_add(attr_hash(kv, buf)));
        self.base ^ a.wrapping_mul(0x9E37_79B9_7F4A_7C15)
    }
    fn row(&self, ts: Ms, suffix: &str, value: f64, tags: &Val) -> Row {
        let mut name = String::with_capacity(self.name.len() + suffix.len());
        name.push_str(self.name);
        name.push_str(suffix);
        metric_row(ts, name, self.res, value, tags)
    }
}

fn tags(attrs: &[pb::KeyValue]) -> Val {
    let mut o = Obj::default();
    for kv in attrs {
        o.put_kv(kv, 256);
    }
    o.finish()
}

fn quantile_suffix(q: f64) -> String {
    if q <= 0.0 {
        ".min".into()
    } else if q >= 1.0 {
        ".max".into()
    } else {
        // 0.5 → .p50, 0.999 → .p99.9
        format!(".p{}", (q * 100_000.0).round() / 1000.0)
    }
}

pub fn map_metrics(req: &pb::MetricsRequest, now: Ms, deltas: &mut Deltas, out: &mut Out) {
    let mut buf = Vec::with_capacity(256);
    for rm in &req.resource_metrics {
        let res = resource(rm.resource.as_ref());
        for sm in &rm.scope_metrics {
            let scope = sm.scope.as_ref().map(|s| s.name.as_str()).unwrap_or("");
            for m in &sm.metrics {
                if m.name.is_empty() {
                    let n = m.gauge.as_ref().map(|g| g.data_points.len()).unwrap_or(0)
                        + m.sum.as_ref().map(|g| g.data_points.len()).unwrap_or(0)
                        + m.histogram.as_ref().map(|g| g.data_points.len()).unwrap_or(0)
                        + m.exponential_histogram.as_ref().map(|g| g.data_points.len()).unwrap_or(0)
                        + m.summary.as_ref().map(|g| g.data_points.len()).unwrap_or(0);
                    out.rejected += n as i64;
                    out.why = "metric without a name";
                    continue;
                }
                buf.clear();
                buf.extend_from_slice(&res.hash.to_le_bytes());
                buf.extend_from_slice(scope.as_bytes());
                buf.push(0);
                buf.extend_from_slice(m.name.as_bytes());
                let s = Series { res: &res, name: clip(&m.name, 200), base: xxhash_rust::xxh3::xxh3_64(&buf) };

                let number = |p: &pb::NumberPoint| p.as_double.or(p.as_int.map(|i| i as f64)).filter(|v| v.is_finite());
                if let Some(g) = &m.gauge {
                    for p in g.data_points.iter().filter(|p| p.flags & NO_RECORDED_VALUE == 0) {
                        match number(p) {
                            Some(v) => out.metrics.push(s.row(ms(p.time_unix_nano, now), "", v, &tags(&p.attributes))),
                            None => out.reject("data point without a finite value"),
                        }
                    }
                }
                if let Some(sum) = &m.sum {
                    // Only a cumulative counter needs converting. A cumulative up-down
                    // counter is a level (queue depth, connections): stored as it is.
                    let to_delta = sum.aggregation_temporality == CUMULATIVE && sum.is_monotonic;
                    for p in sum.data_points.iter().filter(|p| p.flags & NO_RECORDED_VALUE == 0) {
                        let Some(v) = number(p) else {
                            out.reject("data point without a finite value");
                            continue;
                        };
                        let v = if to_delta {
                            match deltas.step(s.key(&p.attributes, &mut buf), p.start_time_unix_nano, p.time_unix_nano, 0, v, &[], true, now) {
                                Step::Delta(_, d, _) => d,
                                Step::Skip => continue,
                                Step::Full => {
                                    out.reject("too many cumulative series");
                                    continue;
                                }
                            }
                        } else {
                            v
                        };
                        out.metrics.push(s.row(ms(p.time_unix_nano, now), "", v, &tags(&p.attributes)));
                    }
                }
                if let Some(h) = &m.histogram {
                    for p in h.data_points.iter().filter(|p| p.flags & NO_RECORDED_VALUE == 0) {
                        if p.bucket_counts.len() > MAX_BUCKETS {
                            out.reject("histogram with more than 1024 buckets");
                            continue;
                        }
                        let sum = p.sum.filter(|x| x.is_finite());
                        let (count, dsum, buckets) = if h.aggregation_temporality == CUMULATIVE {
                            match deltas.step(s.key(&p.attributes, &mut buf) ^ 1, p.start_time_unix_nano, p.time_unix_nano, p.count, sum.unwrap_or(0.0), &p.bucket_counts, false, now) {
                                Step::Delta(c, d, b) => (c, d, Cow::Owned(b)),
                                Step::Skip => continue,
                                Step::Full => {
                                    out.reject("too many cumulative series");
                                    continue;
                                }
                            }
                        } else {
                            (p.count, sum.unwrap_or(0.0), Cow::Borrowed(p.bucket_counts.as_slice()))
                        };
                        let (ts, t) = (ms(p.time_unix_nano, now), tags(&p.attributes));
                        out.metrics.push(s.row(ts, ".count", count as f64, &t));
                        if sum.is_some() {
                            out.metrics.push(s.row(ts, ".sum", dsum, &t));
                        }
                        for (q, suffix) in [(0.5, ".p50"), (0.95, ".p95"), (0.99, ".p99")] {
                            if let Some(v) = hist_quantile(q, &p.explicit_bounds, &buckets, p.min, p.max) {
                                out.metrics.push(s.row(ts, suffix, v, &t));
                            }
                        }
                    }
                }
                if let Some(h) = &m.exponential_histogram {
                    for p in h.data_points.iter().filter(|p| p.flags & NO_RECORDED_VALUE == 0) {
                        let sum = p.sum.filter(|x| x.is_finite());
                        let (count, dsum) = if h.aggregation_temporality == CUMULATIVE {
                            match deltas.step(s.key(&p.attributes, &mut buf) ^ 2, p.start_time_unix_nano, p.time_unix_nano, p.count, sum.unwrap_or(0.0), &[], false, now) {
                                Step::Delta(c, d, _) => (c, d),
                                Step::Skip => continue,
                                Step::Full => {
                                    out.reject("too many cumulative series");
                                    continue;
                                }
                            }
                        } else {
                            (p.count, sum.unwrap_or(0.0))
                        };
                        let (ts, t) = (ms(p.time_unix_nano, now), tags(&p.attributes));
                        out.metrics.push(s.row(ts, ".count", count as f64, &t));
                        if sum.is_some() {
                            out.metrics.push(s.row(ts, ".sum", dsum, &t));
                        }
                    }
                }
                if let Some(su) = &m.summary {
                    for p in su.data_points.iter().filter(|p| p.flags & NO_RECORDED_VALUE == 0) {
                        let (ts, t) = (ms(p.time_unix_nano, now), tags(&p.attributes));
                        // the quantiles are the sender's own, over its own window: stored as they are
                        for q in p.quantile_values.iter().filter(|q| q.value.is_finite()) {
                            out.metrics.push(s.row(ts, &quantile_suffix(q.quantile), q.value, &t));
                        }
                        // count and sum of a summary are always cumulative
                        match deltas.step(s.key(&p.attributes, &mut buf) ^ 3, p.start_time_unix_nano, p.time_unix_nano, p.count, if p.sum.is_finite() { p.sum } else { 0.0 }, &[], false, now) {
                            Step::Delta(c, d, _) => {
                                out.metrics.push(s.row(ts, ".count", c as f64, &t));
                                out.metrics.push(s.row(ts, ".sum", d, &t));
                            }
                            Step::Skip => {}
                            Step::Full => out.reject("too many cumulative series"),
                        }
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------------------- traces

/// The attributes of a span the mapping reads, current semantic-convention
/// names first, the names they replaced second.
#[derive(Default)]
struct SpanAttrs<'a> {
    method: [Option<&'a pb::AnyValue>; 2],
    status: [Option<&'a pb::AnyValue>; 2],
    route: Option<&'a pb::AnyValue>,
    bytes: [Option<&'a pb::AnyValue>; 2],
    peer: Option<&'a pb::AnyValue>,
    address: [Option<&'a pb::AnyValue>; 2],
    url: [Option<&'a pb::AnyValue>; 2],
    db_system: [Option<&'a pb::AnyValue>; 2],
    db_op: [Option<&'a pb::AnyValue>; 2],
    msg_system: Option<&'a pb::AnyValue>,
    msg_op: [Option<&'a pb::AnyValue>; 2],
    rpc_system: [Option<&'a pb::AnyValue>; 2],
    rpc_service: Option<&'a pb::AnyValue>,
}

impl<'a> SpanAttrs<'a> {
    fn read(attrs: &'a [pb::KeyValue]) -> SpanAttrs<'a> {
        let mut a = SpanAttrs::default();
        for kv in attrs {
            let v = kv.value.as_ref();
            match kv.key.as_str() {
                "http.request.method" => a.method[0] = v,
                "http.method" => a.method[1] = v,
                "http.response.status_code" => a.status[0] = v,
                "http.status_code" => a.status[1] = v,
                "http.route" => a.route = v,
                "http.response.body.size" => a.bytes[0] = v,
                "http.response_content_length" => a.bytes[1] = v,
                "peer.service" => a.peer = v,
                "server.address" => a.address[0] = v,
                "net.peer.name" => a.address[1] = v,
                "url.full" => a.url[0] = v,
                "http.url" => a.url[1] = v,
                "db.system.name" => a.db_system[0] = v,
                "db.system" => a.db_system[1] = v,
                "db.operation.name" => a.db_op[0] = v,
                "db.operation" => a.db_op[1] = v,
                "messaging.system" => a.msg_system = v,
                "messaging.operation.type" => a.msg_op[0] = v,
                "messaging.operation" => a.msg_op[1] = v,
                "rpc.system.name" => a.rpc_system[0] = v,
                "rpc.system" => a.rpc_system[1] = v,
                "rpc.service" => a.rpc_service = v,
                _ => {}
            }
        }
        a
    }
}

fn pick<'a>(v: [Option<&'a pb::AnyValue>; 2]) -> Option<Cow<'a, str>> {
    v[0].or(v[1]).map(any_text).filter(|s| !s.is_empty())
}
fn one(v: Option<&pb::AnyValue>) -> Option<Cow<'_, str>> {
    v.map(any_text).filter(|s| !s.is_empty())
}

const HTTP_METHODS: [&str; 9] = ["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS", "CONNECT", "TRACE"];

/// `https://api.stripe.com/v1/charges?x=1` → `api.stripe.com`
fn url_host(url: &str) -> &str {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or(authority);
    match host.rsplit_once(':') {
        Some((h, port)) if !h.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    }
}

pub fn map_traces(req: &pb::TracesRequest, now: Ms, out: &mut Out) {
    for rs in &req.resource_spans {
        let res = resource(rs.resource.as_ref());
        for ss in &rs.scope_spans {
            for sp in &ss.spans {
                if sp.start_time_unix_nano == 0 {
                    out.reject("span without a start time");
                    continue;
                }
                // exceptions are worth a log line whatever kind of span recorded them
                for e in sp.events.iter().filter(|e| e.name == "exception") {
                    let mut a = Obj::default();
                    let mut message = None;
                    for kv in &e.attributes {
                        match kv.key.as_str() {
                            "exception.message" => message = kv.value.as_ref().map(any_text),
                            "exception.stacktrace" => a.put_kv(kv, MAX_STACK),
                            _ => a.put_kv(kv, MAX_ATTR_VALUE),
                        }
                    }
                    let message = message.filter(|m| !m.is_empty()).or_else(|| find(&e.attributes, "exception.type").map(any_text)).filter(|m| !m.is_empty()).unwrap_or(Cow::Borrowed("exception"));
                    a.put("span", J::String(clip(&sp.name, 256).to_string()));
                    if let Some(t) = hex(&sp.trace_id) {
                        a.put("trace_id", J::String(t));
                    }
                    if let Some(s) = hex(&sp.span_id) {
                        a.put("span_id", J::String(s));
                    }
                    for (k, v) in &res.extra {
                        a.put(k, v.clone());
                    }
                    let at = if e.time_unix_nano != 0 { e.time_unix_nano } else { sp.end_time_unix_nano };
                    out.logs.push(log_row(ms(at, now), &res, "error", &message, a));
                }
                out.spans.extend(span_row(sp, &res, now));
                let (server, kind) = match sp.kind {
                    KIND_SERVER | KIND_CONSUMER => (true, "http"),
                    KIND_CLIENT | KIND_PRODUCER => (false, "vendor"),
                    // INTERNAL and unspecified spans are steps inside a request, not requests
                    _ => continue,
                };
                let a = SpanAttrs::read(&sp.attributes);
                let failed = sp.status.as_ref().map(|s| s.code) == Some(STATUS_ERROR);
                let status = a.status[0].or(a.status[1]).and_then(any_num).map(|s| s as i64).filter(|s| (100..1000).contains(s)).unwrap_or(if failed { 500 } else { 200 });
                let duration_ms = sp.end_time_unix_nano.saturating_sub(sp.start_time_unix_nano) as f64 / 1e6;
                let bytes = a.bytes[0].or(a.bytes[1]).and_then(any_num).filter(|b| *b >= 0.0);
                let name = sp.name.as_str();
                let mut method = pick(a.method).map(|m| Cow::Owned(m.to_ascii_uppercase()));
                // "GET /users/{id}": the method is not part of the route
                let (first, after) = name.split_once(' ').unwrap_or((name, ""));
                if method.is_none() && !after.is_empty() && HTTP_METHODS.contains(&first) {
                    method = Some(Cow::Borrowed(first));
                }
                let named = if method.as_deref() == Some(first) { after } else { name };
                let named = if named.trim().is_empty() { name } else { named.trim() };
                let ts = ms(sp.start_time_unix_nano, now);
                if server {
                    let method = method.or_else(|| pick(a.msg_op).or_else(|| pick(a.rpc_system)).map(|m| Cow::Owned(m.to_ascii_uppercase()))).unwrap_or_default();
                    let route = one(a.route).unwrap_or(Cow::Borrowed(named));
                    out.requests.push(request_row(ts, &res, kind, &method, &route, status, duration_ms, bytes));
                } else {
                    // the thing called: a name someone gave it, else what kind of system it is, else where it lives
                    let target = one(a.peer)
                        .or_else(|| pick(a.db_system))
                        .or_else(|| one(a.msg_system))
                        .or_else(|| pick(a.address))
                        .or_else(|| pick(a.url).map(|u| Cow::<str>::Owned(url_host(&u).to_string())).filter(|h| !h.is_empty()))
                        .or_else(|| one(a.rpc_service))
                        .unwrap_or(Cow::Borrowed("unknown"));
                    let method = method.or_else(|| pick(a.db_op).or_else(|| pick(a.msg_op)).or_else(|| pick(a.rpc_system)).map(|m| Cow::Owned(m.to_ascii_uppercase()))).unwrap_or_default();
                    // named "<vendor>: <operation>"
                    let route = format!("{target}: {name}");
                    out.requests.push(request_row(ts, &res, kind, &method, &route, status, duration_ms, bytes));
                }
            }
        }
    }
}

// --------------------------------------------------------------------- http

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Signal {
    Logs,
    Metrics,
    Traces,
}

impl Signal {
    fn rejected_key(self) -> &'static str {
        match self {
            Signal::Logs => "rejectedLogRecords",
            Signal::Metrics => "rejectedDataPoints",
            Signal::Traces => "rejectedSpans",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Enc {
    Proto,
    Json,
}

impl Enc {
    fn content_type(self) -> &'static str {
        match self {
            Enc::Proto => "application/x-protobuf",
            Enc::Json => "application/json",
        }
    }
}

/// A refused export: HTTP status, the matching gRPC status code, and a message for whoever reads the exporter's log.
#[derive(Debug)]
pub struct Fail(pub StatusCode, pub i32, pub String);

// google.rpc.Code
const INVALID_ARGUMENT: i32 = 3;
const RESOURCE_EXHAUSTED: i32 = 8;
const INTERNAL: i32 = 13;
const UNAVAILABLE: i32 = 14;
const PERMISSION_DENIED: i32 = 7;
const UNAUTHENTICATED: i32 = 16;

fn failure(enc: Enc, f: Fail) -> Response {
    let body = match enc {
        Enc::Proto => pb::Status { code: f.1, message: f.2 }.encode_to_vec(),
        Enc::Json => json!({"code": f.1, "message": f.2}).to_string().into_bytes(),
    };
    let mut r = (f.0, [(header::CONTENT_TYPE, enc.content_type())], body).into_response();
    if f.0 == StatusCode::SERVICE_UNAVAILABLE {
        // retryable; tell the exporter when
        r.headers_mut().insert(header::RETRY_AFTER, header::HeaderValue::from_static("5"));
    }
    if f.0 == StatusCode::UNAUTHORIZED {
        r.headers_mut().insert(header::WWW_AUTHENTICATE, header::HeaderValue::from_static("Bearer"));
    }
    r
}

fn success(enc: Enc, signal: Signal, rejected: i64, why: &str) -> Response {
    let body = match (enc, rejected > 0) {
        // an empty message: everything was accepted
        (Enc::Proto, false) => Vec::new(),
        (Enc::Json, false) => b"{}".to_vec(),
        (Enc::Proto, true) => pb::ExportResponse { partial_success: Some(pb::PartialSuccess { rejected, error_message: why.to_string() }) }.encode_to_vec(),
        // 64-bit integers are strings in protobuf JSON
        (Enc::Json, true) => json!({"partialSuccess": {signal.rejected_key(): rejected.to_string(), "errorMessage": why}}).to_string().into_bytes(),
    };
    (StatusCode::OK, [(header::CONTENT_TYPE, enc.content_type())], body).into_response()
}

fn gunzip(body: &[u8]) -> Result<Bytes, Fail> {
    use std::io::Read;
    let mut out = Vec::with_capacity((body.len() * 4).min(MAX_BODY));
    flate2::bufread::MultiGzDecoder::new(body)
        .take(MAX_BODY as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| Fail(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, format!("invalid gzip body: {e}")))?;
    if out.len() > MAX_BODY {
        return Err(Fail(StatusCode::PAYLOAD_TOO_LARGE, RESOURCE_EXHAUSTED, format!("body is larger than {} MB uncompressed", MAX_BODY >> 20)));
    }
    Ok(Bytes::from(out))
}

fn decode<T: Message + Default + serde::de::DeserializeOwned>(enc: Enc, body: Bytes) -> Result<T, Fail> {
    match enc {
        Enc::Proto => T::decode(body).map_err(|e| format!("invalid protobuf: {e}")),
        Enc::Json => serde_json::from_slice(&body).map_err(|e| format!("invalid JSON: {e}")),
    }
    .map_err(|m| Fail(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, m))
}

/// Decode one export and map it to rows.
pub fn convert(signal: Signal, enc: Enc, gzip: bool, body: Bytes, now: Ms, deltas: &Mutex<Deltas>) -> Result<Out, Fail> {
    let body = if gzip { gunzip(&body)? } else { body };
    let mut out = Out::default();
    match signal {
        Signal::Logs => map_logs(&decode(enc, body)?, now, &mut out),
        Signal::Metrics => map_metrics(&decode(enc, body)?, now, &mut deltas.lock(), &mut out),
        Signal::Traces => map_traces(&decode(enc, body)?, now, &mut out),
    }
    Ok(out)
}

fn unavailable(why: String) -> Fail {
    Fail(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE, why)
}

/// Decode, map, and hand the rows to the same entry point `/api/ingest` uses.
/// The tickets say when (and whether) the rows are safely stored.
fn process(app: &App, sender: &crate::auth::KeyInfo, signal: Signal, enc: Enc, gzip: bool, body: Bytes) -> Result<(Vec<Ticket>, i64, &'static str), Fail> {
    let t0 = std::time::Instant::now();
    let size = body.len();
    let now = now_ms();
    let cfg = app.protect.settings();
    let stats = app.protect.stats.api(match signal {
        Signal::Logs => "otlp_logs",
        Signal::Metrics => "otlp_metrics",
        Signal::Traces => "otlp_traces",
    });
    stats.requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // the circuit breaker (rows per second over all ingest): refuse while it is open
    if let Err(wait) = app.protect.breaker.admit(0, &cfg.ingest, now) {
        stats.breaker.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return Err(unavailable(format!("ingest is paused: too many rows per second; retry in {wait} s")));
    }
    // An exporter that got no answer (a timeout, a 503 after the rows were buffered, a
    // crash) sends the same bytes again. Each dataset's rows are stored under a key made
    // of the body's hash, so the repeat stores only what the first attempt did not — a
    // trace export whose requests were stored and whose error logs were refused is
    // completed, not doubled. The keys are journaled with the rows: this holds across a
    // restart too. Two different exports cannot collide: their timestamps differ.
    let window = cfg.ingest.otlp_dedupe_window_s * 1000;
    let body_hash = xxhash_rust::xxh3::xxh3_128(&body).to_le_bytes();
    let key = |ds: usize| if window > 0 { Some(crate::ingest::idem_key(&[b"otlp", &[signal as u8, ds as u8], &body_hash])) } else { None };
    if signal == Signal::Metrics {
        // (before decoding: a repeat must not move the cumulative baselines)
        if let Some((ticket, _)) = key(METRICS).and_then(|k| app.replayed(k)) {
            stats.duplicate_requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok((vec![ticket], 0, ""));
        }
    }
    let mut out = convert(signal, enc, gzip, body, now, &DELTAS.of(app).0)?;
    out.spans.retain(|r| sampled(r.s(7), cfg.ingest.trace_sample_pct));
    let rows = out.requests.len() + out.logs.len() + out.metrics.len() + out.spans.len();
    app.protect.breaker.charge(rows, &cfg.ingest, now);
    let mut tickets = Vec::with_capacity(3);
    for (ds, rows) in [(REQUESTS, out.requests), (LOGS, out.logs), (METRICS, out.metrics), (SPANS, out.spans)] {
        if !rows.is_empty() {
            let mut rows = rows;
            app.stamp_rows(ds, &mut rows, sender, None);
            let once = app.ingest_once(ds, rows, key(ds), Vec::new(), window, None);
            stats.accepted_rows.fetch_add(once.stored as u64, std::sync::atomic::Ordering::Relaxed);
            stats.duplicate_rows.fetch_add(once.duplicates as u64, std::sync::atomic::Ordering::Relaxed);
            tickets.push(once.ticket);
        }
    }
    tracing::debug!("otlp {signal:?}: {size} bytes → {rows} rows, {} rejected, {:.2} ms", out.rejected, t0.elapsed().as_secs_f64() * 1000.0);
    Ok((tickets, out.rejected, out.why))
}

/// The gate's refusal of an export (no key, unknown key, a removed project or source,
/// setup not done), in the encoding the exporter speaks.
pub fn refuse(headers: &HeaderMap, status: StatusCode, why: &str) -> Response {
    let media = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let enc = if media == "application/json" { Enc::Json } else { Enc::Proto };
    let code = if status == StatusCode::SERVICE_UNAVAILABLE { UNAVAILABLE } else if status == StatusCode::FORBIDDEN { PERMISSION_DENIED } else { UNAUTHENTICATED };
    failure(enc, Fail(status, code, why.into()))
}

async fn export(app: Arc<App>, sender: crate::auth::KeyInfo, signal: Signal, headers: HeaderMap, body: Result<Bytes, BytesRejection>) -> Response {
    let h = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("");
    let media = h(header::CONTENT_TYPE).split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let enc = match media.as_str() {
        "application/x-protobuf" | "application/protobuf" => Enc::Proto,
        "application/json" => Enc::Json,
        _ => return failure(Enc::Proto, Fail(StatusCode::UNSUPPORTED_MEDIA_TYPE, INVALID_ARGUMENT, "Content-Type must be application/x-protobuf or application/json".into())),
    };
    let gzip = match h(header::CONTENT_ENCODING).trim().to_ascii_lowercase().as_str() {
        "" | "identity" => false,
        "gzip" => true,
        other => return failure(enc, Fail(StatusCode::UNSUPPORTED_MEDIA_TYPE, INVALID_ARGUMENT, format!("Content-Encoding '{other}' is not supported (use gzip or none)"))),
    };
    let body = match body {
        Ok(b) => b,
        Err(e) => {
            let status = e.status();
            let code = if status == StatusCode::PAYLOAD_TOO_LARGE { RESOURCE_EXHAUSTED } else { INVALID_ARGUMENT };
            return failure(enc, Fail(status, code, e.body_text()));
        }
    };
    if app.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
        return failure(enc, unavailable("shutting down".into()));
    }
    // `App::ingest` asks the same question. Asking before decoding keeps an overloaded
    // server from doing the work, and keeps a refused metrics export from moving the
    // cumulative baselines (the retry would then look like a repeat and add nothing).
    if let Some(why) = app.journal.refusing() {
        return failure(enc, unavailable(why));
    }
    let res = if body.len() > INLINE_BODY {
        let a = app.clone();
        let k = sender.clone();
        tokio::task::spawn_blocking(move || process(&a, &k, signal, enc, gzip, body)).await.unwrap_or_else(|e| Err(Fail(StatusCode::INTERNAL_SERVER_ERROR, INTERNAL, e.to_string())))
    } else {
        process(&app, &sender, signal, enc, gzip, body)
    };
    let (tickets, rejected, why) = match res {
        Ok(r) => r,
        Err(f) => return failure(enc, f),
    };
    // Acknowledged only once the rows would survive a crash. A refusal (the writer is
    // behind, the journal cannot be written) is a 503: exporters retry those.
    for t in tickets {
        if let Err(e) = app.durable(t).await {
            return failure(enc, unavailable(e));
        }
    }
    success(enc, signal, rejected, why)
}

async fn logs(St(app): St, axum::Extension(key): axum::Extension<crate::auth::KeyInfo>, headers: HeaderMap, body: Result<Bytes, BytesRejection>) -> Response {
    export(app, key, Signal::Logs, headers, body).await
}
async fn metrics(St(app): St, axum::Extension(key): axum::Extension<crate::auth::KeyInfo>, headers: HeaderMap, body: Result<Bytes, BytesRejection>) -> Response {
    export(app, key, Signal::Metrics, headers, body).await
}
async fn traces(St(app): St, axum::Extension(key): axum::Extension<crate::auth::KeyInfo>, headers: HeaderMap, body: Result<Bytes, BytesRejection>) -> Response {
    export(app, key, Signal::Traces, headers, body).await
}

/// The standard OTLP/HTTP paths.
pub fn routes() -> Router<Arc<App>> {
    Router::new().route("/v1/logs", post(logs)).route("/v1/metrics", post(metrics)).route("/v1/traces", post(traces)).layer(DefaultBodyLimit::max(MAX_BODY))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::DATASETS;

    const T0: u64 = 1_766_534_400_000_000_000;
    const NOW: Ms = 1_766_534_460_000;

    fn attrs(r: &Row, i: usize) -> J {
        match &r.v[i] {
            Val::J(Some(s)) => serde_json::from_str(s).unwrap(),
            _ => json!({}),
        }
    }

    /// (method, route, status, kind) of a requests row
    fn req(r: &Row) -> (&str, &str, f64, &str) {
        (r.s(3), r.s(4), r.n(5).unwrap(), r.s(2))
    }

    fn proto_and_json<T: Message + Default + serde::de::DeserializeOwned + PartialEq>(text: &str) -> (T, T) {
        let from_json: T = decode(Enc::Json, Bytes::from(text.to_string())).unwrap();
        let from_proto: T = decode(Enc::Proto, Bytes::from(from_json.encode_to_vec())).unwrap();
        (from_proto, from_json)
    }

    #[test]
    fn rows_match_the_schema() {
        let names = |ds: usize| DATASETS[ds].fields.iter().map(|f| f.name).collect::<Vec<_>>();
        assert_eq!(names(REQUESTS), ["service", "host", "kind", "method", "route", "status", "status_class", "duration_ms", "bytes", "site", "origin"]);
        assert_eq!(names(LOGS), ["service", "host", "level", "message", "attrs", "site", "origin"]);
        assert_eq!(names(METRICS), ["name", "host", "service", "value", "tags", "site", "origin"]);
        assert_eq!(names(SPANS), ["service", "host", "name", "kind", "status", "entry", "duration_ms", "trace_id", "span_id", "parent_id", "us", "message", "attrs", "site", "origin"]);
        // (rows are built without project and source: `App::stamp_rows` adds them from the key)
    }

    const TRACES: &str = r#"{"resourceSpans":[{
      "resource":{"attributes":[
        {"key":"service.name","value":{"stringValue":"shop"}},
        {"key":"k8s.pod.name","value":{"stringValue":"shop-7d9f"}},
        {"key":"deployment.environment.name","value":{"stringValue":"prod"}}],"droppedAttributesCount":0},
      "scopeSpans":[{"scope":{"name":"http","version":"1"},"spans":[
        {"traceId":"5B8EFFF798038103D269B633813FC60C","spanId":"EEE19B7EC3C1B174","parentSpanId":"","flags":256,
         "name":"GET /users/{id}","kind":2,"startTimeUnixNano":"1766534400000000000","endTimeUnixNano":"1766534400250000000",
         "attributes":[{"key":"http.request.method","value":{"stringValue":"GET"}},{"key":"http.route","value":{"stringValue":"/users/{id}"}},
                       {"key":"http.response.status_code","value":{"intValue":"404"}},{"key":"http.response.body.size","value":{"intValue":512}}],
         "status":{}},
        {"traceId":"5b8efff798038103d269b633813fc60c","spanId":"eee19b7ec3c1b175","name":"POST","kind":3,
         "startTimeUnixNano":1766534400010000000,"endTimeUnixNano":"1766534400110000000",
         "attributes":[{"key":"http.method","value":{"stringValue":"post"}},{"key":"http.status_code","value":{"intValue":"503"}},
                       {"key":"http.url","value":{"stringValue":"https://user:pw@api.stripe.com:443/v1/charges?x=1"}}],
         "status":{"code":2,"message":"upstream"}},
        {"traceId":"5b8efff798038103d269b633813fc60c","spanId":"eee19b7ec3c1b176","name":"SELECT shop.users","kind":"SPAN_KIND_CLIENT",
         "startTimeUnixNano":"1766534400020000000","endTimeUnixNano":"1766534400023500000",
         "attributes":[{"key":"db.system.name","value":{"stringValue":"postgresql"}},{"key":"db.operation.name","value":{"stringValue":"select"}},
                       {"key":"server.address","value":{"stringValue":"10.0.0.5"}}]},
        {"traceId":"5b8efff798038103d269b633813fc60c","spanId":"eee19b7ec3c1b177","name":"render","kind":1,
         "startTimeUnixNano":"1766534400030000000","endTimeUnixNano":"1766534400040000000",
         "events":[{"timeUnixNano":"1766534400035000000","name":"exception","attributes":[
            {"key":"exception.type","value":{"stringValue":"ValueError"}},{"key":"exception.message","value":{"stringValue":"bad id"}},
            {"key":"exception.stacktrace","value":{"stringValue":"Traceback…"}}]},
           {"timeUnixNano":"1766534400036000000","name":"cache.miss"}],
         "status":{"code":2}},
        {"traceId":"5b8efff798038103d269b633813fc60c","spanId":"eee19b7ec3c1b178","name":"orders process","kind":5,
         "startTimeUnixNano":"1766534400050000000","endTimeUnixNano":"1766534400090000000",
         "attributes":[{"key":"messaging.system","value":{"stringValue":"kafka"}},{"key":"messaging.operation.type","value":{"stringValue":"process"}}],
         "status":{"code":2}},
        {"traceId":"5b8efff798038103d269b633813fc60c","spanId":"eee19b7ec3c1b179","name":"GET","kind":2,
         "startTimeUnixNano":"1766534400060000000","endTimeUnixNano":"1766534400061000000",
         "attributes":[{"key":"http.request.method","value":{"stringValue":"GET"}},{"key":"url.path","value":{"stringValue":"/wp-login.php"}}],
         "status":{"code":1}},
        {"name":"no start","kind":2}
      ]}]}],"somethingNew":{"x":1}}"#;

    #[test]
    fn spans_become_requests_and_exceptions_become_logs() {
        let (p, j) = proto_and_json::<pb::TracesRequest>(TRACES);
        assert!(p == j);
        let (mut a, mut b) = (Out::default(), Out::default());
        map_traces(&p, NOW, &mut a);
        map_traces(&j, NOW, &mut b);
        assert_eq!(format!("{:?}{:?}", a.requests, a.logs), format!("{:?}{:?}", b.requests, b.logs));
        assert_eq!((a.requests.len(), a.logs.len(), a.rejected, a.why), (5, 1, 1, "span without a start time"));

        let r = &a.requests[0];
        assert_eq!((r.ts, r.s(0), r.s(1)), (1_766_534_400_000, "shop", "shop-7d9f"));
        assert_eq!(req(r), ("GET", "/users/{id}", 404.0, "http"));
        assert_eq!((r.s(6), r.n(7), r.n(8)), ("4xx", Some(250.0), Some(512.0)));
        // old attribute names, ERROR status, the vendor named by the URL's host
        assert_eq!(req(&a.requests[1]), ("POST", "api.stripe.com: POST", 503.0, "vendor"));
        assert_eq!(a.requests[1].n(7), Some(100.0));
        // a database call: no HTTP status, not failed → 200; the system names the vendor
        assert_eq!(req(&a.requests[2]), ("SELECT", "postgresql: SELECT shop.users", 200.0, "vendor"));
        assert_eq!(a.requests[2].n(7), Some(3.5));
        // a consumer that failed, without an HTTP status → 500
        assert_eq!(req(&a.requests[3]), ("PROCESS", "orders process", 500.0, "http"));
        // no http.route: the span name, never the raw path
        assert_eq!(req(&a.requests[4]), ("GET", "GET", 200.0, "http"));

        // every span with ids is kept for the trace view, whatever its kind
        assert_eq!(format!("{:?}", a.spans), format!("{:?}", b.spans));
        assert_eq!(a.spans.iter().map(|s| (s.s(2), s.s(3), s.s(4), s.s(5))).collect::<Vec<_>>(), [
            ("GET /users/{id}", "server", "ok", "root"),
            ("POST", "client", "error", "root"),
            ("SELECT shop.users", "client", "ok", "root"),
            ("render", "internal", "error", "root"),
            ("orders process", "consumer", "error", "root"),
            ("GET", "server", "ok", "root"),
        ]);
        let s = &a.spans[1];
        assert_eq!((s.s(7), s.s(8), s.n(6), s.s(11)), ("5b8efff798038103d269b633813fc60c", "eee19b7ec3c1b175", Some(100.0), "upstream"));

        let l = &a.logs[0];
        assert_eq!((l.ts, l.s(0), l.s(2), l.s(3)), (1_766_534_400_035, "shop", "error", "bad id"));
        assert_eq!(
            attrs(l, 4),
            json!({"exception": {"type": "ValueError", "stacktrace": "Traceback…"}, "span": "render",
                   "trace_id": "5b8efff798038103d269b633813fc60c", "span_id": "eee19b7ec3c1b177", "deployment": {"environment": {"name": "prod"}}})
        );
    }

    #[test]
    fn spans_know_where_they_belong() {
        let span = |kind: i32, parent: Vec<u8>, start: u64| pb::Span { trace_id: vec![1; 16], span_id: vec![2; 8], parent_span_id: parent, name: "x".into(), kind, start_time_unix_nano: start, end_time_unix_nano: start + 1_500, ..Default::default() };
        let res = resource(None);
        let row = |kind, parent, start| span_row(&span(kind, parent, start), &res, NOW).unwrap();
        assert_eq!(row(KIND_SERVER, vec![], T0).s(5), "root");
        assert_eq!(row(KIND_SERVER, vec![0; 8], T0).s(5), "root");
        assert_eq!(row(KIND_SERVER, vec![3; 8], T0).s(5), "service");
        assert_eq!(row(KIND_CONSUMER, vec![3; 8], T0).s(5), "service");
        assert_eq!(row(KIND_CLIENT, vec![3; 8], T0).s(5), "");
        let r = row(1, vec![3; 8], T0 + 1_234_567);
        assert_eq!((r.s(9), r.n(10), r.n(6)), ("0303030303030303", Some(234.0), Some(0.0015)));
        // without ids there is no trace to show
        assert!(span_row(&pb::Span { trace_id: vec![], ..span(1, vec![], T0) }, &res, NOW).is_none());
        assert!(span_row(&pb::Span { span_id: vec![0; 8], ..span(1, vec![], T0) }, &res, NOW).is_none());
    }

    #[test]
    fn sampling_keeps_about_the_share_asked_for() {
        let ids: Vec<String> = (0..20_000).map(|i| format!("{i:032x}")).collect();
        let kept = |pct: f64| ids.iter().filter(|i| sampled(i, pct)).count();
        assert_eq!((kept(0.0), kept(100.0)), (0, 20_000));
        assert!((1_800..2_200).contains(&kept(10.0)), "{}", kept(10.0));
        // a trace kept at a low share is kept at every higher one
        assert!(ids.iter().filter(|i| sampled(i, 5.0)).all(|i| sampled(i, 50.0)));
    }

    #[test]
    fn span_status_mapping() {
        let status = |kind: i32, http: Option<i64>, code: i32| {
            let mut sp = pb::Span { name: "x".into(), kind, start_time_unix_nano: T0, end_time_unix_nano: T0 + 1, status: Some(pb::SpanStatus { code, ..Default::default() }), ..Default::default() };
            if let Some(h) = http {
                sp.attributes.push(pb::KeyValue { key: "http.response.status_code".into(), value: Some(pb::AnyValue { int_value: Some(h), ..Default::default() }) });
            }
            let req = pb::TracesRequest { resource_spans: vec![pb::ResourceSpans { resource: None, scope_spans: vec![pb::ScopeSpans { spans: vec![sp] }] }] };
            let mut out = Out::default();
            map_traces(&req, NOW, &mut out);
            out.requests.first().map(|r| (r.n(5).unwrap() as i64, r.s(6).to_string(), r.s(2).to_string(), r.s(0).to_string()))
        };
        let row = |s: i64, class: &str, kind: &str| Some((s, class.to_string(), kind.to_string(), "unknown".to_string()));
        assert_eq!(status(KIND_SERVER, Some(201), 0), row(201, "2xx", "http"));
        assert_eq!(status(KIND_SERVER, Some(503), STATUS_ERROR), row(503, "5xx", "http"));
        // the HTTP status wins over the span status
        assert_eq!(status(KIND_SERVER, Some(404), STATUS_ERROR), row(404, "4xx", "http"));
        assert_eq!(status(KIND_SERVER, None, STATUS_ERROR), row(500, "5xx", "http"));
        assert_eq!(status(KIND_SERVER, None, 0), row(200, "2xx", "http"));
        assert_eq!(status(KIND_SERVER, None, 1), row(200, "2xx", "http"));
        assert_eq!(status(KIND_CONSUMER, None, STATUS_ERROR), row(500, "5xx", "http"));
        assert_eq!(status(KIND_CLIENT, None, STATUS_ERROR), row(500, "5xx", "vendor"));
        assert_eq!(status(KIND_PRODUCER, None, 0), row(200, "2xx", "vendor"));
        // INTERNAL and unspecified spans are not stored
        assert_eq!(status(1, Some(200), 0), None);
        assert_eq!(status(0, Some(200), 0), None);
    }

    const LOGS_JSON: &str = r#"{"resourceLogs":[{
      "resource":{"attributes":[{"key":"service.name","value":{"stringValue":"api"}},{"key":"host.name","value":{"stringValue":"h1"}},
                                {"key":"service.version","value":{"stringValue":"1.4.2"}}]},
      "scopeLogs":[{"scope":{"name":"app.db"},"logRecords":[
        {"timeUnixNano":"1766534400123456789","observedTimeUnixNano":"1766534400200000000","severityNumber":13,"severityText":"WARNING",
         "body":{"stringValue":"slow query"},
         "attributes":[{"key":"db.rows","value":{"intValue":"42"}},{"key":"code.function.name","value":{"stringValue":"run"}},
                       {"key":"ok","value":{"boolValue":false}},{"key":"ratio","value":{"doubleValue":0.5}}],
         "traceId":"5b8efff798038103d269b633813fc60c","spanId":"eee19b7ec3c1b174","flags":1},
        {"observedTimeUnixNano":"1766534401000000000","severityNumber":21,"severityText":"FATAL",
         "body":{"kvlistValue":{"values":[{"key":"msg","value":{"stringValue":"down"}},{"key":"codes","value":{"arrayValue":{"values":[{"intValue":"1"},{"intValue":2}]}}}]}},
         "traceId":"","spanId":"0000000000000000"},
        {"timeUnixNano":"1766534402000000000","severityText":"notice","body":{"intValue":"7"},"eventName":"user.login"},
        {"timeUnixNano":"1766534403000000000","severityNumber":"SEVERITY_NUMBER_DEBUG2","eventName":"cache.evicted","body":null,"attributes":null}
      ]}]}]}"#;

    #[test]
    fn log_records_become_log_rows() {
        let (p, j) = proto_and_json::<pb::LogsRequest>(LOGS_JSON);
        assert!(p == j);
        let (mut a, mut b) = (Out::default(), Out::default());
        map_logs(&p, NOW, &mut a);
        map_logs(&j, NOW, &mut b);
        assert_eq!(format!("{:?}", a.logs), format!("{:?}", b.logs));
        assert_eq!((a.logs.len(), a.rejected), (4, 0));

        let l = &a.logs[0];
        assert_eq!((l.ts, l.s(0), l.s(1), l.s(2), l.s(3)), (1_766_534_400_123, "api", "h1", "warn", "slow query"));
        assert_eq!(
            attrs(l, 4),
            json!({"db": {"rows": 42}, "code": {"function": {"name": "run"}}, "ok": false, "ratio": 0.5, "scope": "app.db",
                   "trace_id": "5b8efff798038103d269b633813fc60c", "span_id": "eee19b7ec3c1b174", "service": {"version": "1.4.2"}})
        );
        // no event time: the observed time; FATAL is an error, and says so; a structured body is JSON text
        let l = &a.logs[1];
        assert_eq!((l.ts, l.s(2), l.s(3)), (1_766_534_401_000, "error", r#"{"msg":"down","codes":[1,2]}"#));
        assert_eq!(attrs(l, 4), json!({"severity": "FATAL", "scope": "app.db", "service": {"version": "1.4.2"}}));
        // no severity number: the text decides
        let l = &a.logs[2];
        assert_eq!((l.s(2), l.s(3)), ("info", "7"));
        assert_eq!(attrs(l, 4)["event_name"], json!("user.login"));
        assert_eq!(attrs(l, 4)["severity"], json!("notice"));
        // no body: the event name is the message
        assert_eq!((a.logs[3].s(2), a.logs[3].s(3)), ("debug", "cache.evicted"));
    }

    fn varint(mut n: usize, out: &mut Vec<u8>) {
        while n >= 0x80 {
            out.push(n as u8 | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
    }
    /// A length-delimited protobuf field, written by hand.
    fn ld(field: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![field << 3 | 2];
        varint(payload.len(), &mut out);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn protobuf_wire_format_written_by_hand() {
        // not produced by the structs above: field numbers straight from logs.proto
        let any = |s: &str| ld(1, s.as_bytes());
        let kv = |k: &str, v: &str| [ld(1, k.as_bytes()), ld(2, &any(v))].concat();
        let mut rec = vec![1 << 3 | 1];
        rec.extend_from_slice(&(T0 + 5_000_000).to_le_bytes()); // time_unix_nano, fixed64
        rec.extend_from_slice(&[2 << 3, 17]); // severity_number = ERROR
        rec.extend(ld(3, b"ERROR"));
        rec.extend(ld(5, &any("boom")));
        rec.extend(ld(6, &kv("user.id", "u1")));
        rec.extend_from_slice(&[7 << 3, 3]); // dropped_attributes_count: not declared here, must be skipped
        rec.extend_from_slice(&[8 << 3 | 5, 1, 0, 0, 0]); // flags, fixed32: skipped
        rec.extend(ld(9, &[0xab; 16]));
        rec.extend(ld(10, &[0xcd; 8]));
        let scope_logs = [ld(1, &[ld(1, b"lib"), ld(2, b"1.0")].concat()), ld(2, &rec), ld(3, b"https://opentelemetry.io/schemas/1.30.0")].concat();
        let resource = ld(1, &kv("service.name", "api"));
        let body = ld(1, &[ld(1, &resource), ld(2, &scope_logs)].concat());

        let out = convert(Signal::Logs, Enc::Proto, false, Bytes::from(body), NOW, &Mutex::new(Deltas::new(0))).unwrap();
        let l = &out.logs[0];
        assert_eq!((l.ts, l.s(0), l.s(2), l.s(3)), (1_766_534_400_005, "api", "error", "boom"));
        assert_eq!(attrs(l, 4), json!({"user": {"id": "u1"}, "scope": "lib", "trace_id": "ab".repeat(16), "span_id": "cd".repeat(8)}));
    }

    fn unhex(s: &str) -> Bytes {
        Bytes::from((0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect::<Vec<u8>>())
    }

    /// Requests serialized by the official protobuf classes (the `opentelemetry-proto`
    /// Python package, 1.46.2), with every field the mapping reads set and a number
    /// of fields it does not declare (links, exemplars, dropped counts, schema URLs,
    /// exponential buckets): the bytes a real sender puts on the wire.
    const GOLD_TRACES: &str = "0aef030a2d0a160a0c736572766963652e6e616d6512060a04676f6c640a110a09686f73742e6e616d6512040a02673110021294030a080a036c69621201391284030a100102030405060708090a0b0c0d0e0f10120801020304050607081a03613d62220802030405060708092a0f505554202f6974656d732f7b69647d30023900008263adfd83184120bc4064adfd83184a1c0a13687474702e726571756573742e6d6574686f6412050a035055544a1b0a0a687474702e726f757465120d0a0b2f6974656d732f7b69647d4a200a19687474702e726573706f6e73652e7374617475735f636f6465120318f7034a1d0a17687474702e726573706f6e73652e626f64792e73697a651202184d4a0b0a057265747279120210014a120a05726174696f120921000000000000d03f50015a550940429163adfd83181209657863657074696f6e1a1b0a0e657863657074696f6e2e7479706512090a07494f4572726f721a200a11657863657074696f6e2e6d657373616765120b0a096469736b20676f6e65200360016a260a10000000000000000000000000000000001208000000000000000022080a017812030a017970017a0a12066661696c656418028501010100001a01781a2768747470733a2f2f6f70656e74656c656d657472792e696f2f736368656d61732f312e33302e30";
    const GOLD_METRICS: &str = "0a85040a180a160a0c736572766963652e6e616d6512060a04676f6c6412e8030a050a036c696212450a0474656d701201641a0343656c2a350a1f1901008263adfd83182100000000008035403a0b0a04726f6f6d12030a01610a121901008263adfd831831000000000000000012680a04686974733a600a5a1100008263adfd83181902008263adfd83182a2e1100008263adfd831819000000000000f03f220800000000000000002a10000000000000000000000000000000003109000000000000003a0d0a04706c616e12050a0370726f10021801127d0a036c61744a760a721100008263adfd83181903008263adfd8318211400000000000000290000000000407f40322000000000000000000a000000000000000a0000000000000000000000000000003a18000000000000244000000000000034400000000000004940590000000000002640610000000000804640100112550a04656c6174524d0a491904008263adfd83182103000000000000002900000000000028403006390100000000000000420608081202010161000000000000f03f69000000000000224071000000000000e03f100112400a0267635a3a0a381100008263adfd83181905008263adfd8318210400000000000000290000000000000440321209ae47e17a14aeef3f11666666666666fe3f12160a057374616c652a0d0a0b1906008263adfd83184001";

    #[test]
    fn protobuf_from_the_official_encoder() {
        let d = Mutex::new(Deltas::new(T0));
        let out = convert(Signal::Traces, Enc::Proto, false, unhex(GOLD_TRACES), NOW, &d).unwrap();
        assert_eq!((out.requests.len(), out.logs.len(), out.rejected), (1, 1, 0));
        let r = &out.requests[0];
        assert_eq!((r.ts, r.s(0), r.s(1), req(r)), (1_766_534_400_000, "gold", "g1", ("PUT", "/items/{id}", 503.0, "http")));
        assert_eq!((r.s(6), r.n(7), r.n(8)), ("5xx", Some(12.5), Some(77.0)));
        let l = &out.logs[0];
        assert_eq!((l.ts, l.s(2), l.s(3)), (1_766_534_400_001, "error", "disk gone"));
        assert_eq!(attrs(l, 4), json!({"exception": {"type": "IOError"}, "span": "PUT /items/{id}", "trace_id": "0102030405060708090a0b0c0d0e0f10", "span_id": "0102030405060708"}));

        let out = convert(Signal::Metrics, Enc::Proto, false, unhex(GOLD_METRICS), NOW, &d).unwrap();
        let got: Vec<(&str, f64)> = out.metrics.iter().map(|r| (r.s(0), r.n(3).unwrap())).collect();
        assert_eq!(
            got,
            [("temp", 21.5), ("temp", 0.0), ("hits", 9.0), ("lat.count", 20.0), ("lat.sum", 500.0), ("lat.p50", 20.0), ("lat.p95", 42.5), ("lat.p99", 44.5), ("elat.count", 3.0), ("elat.sum", 12.0), ("gc.p99", 1.9), ("gc.count", 4.0), ("gc.sum", 2.5)]
        );
        assert_eq!(out.rejected, 0);
        assert_eq!((out.metrics[0].s(2), attrs(&out.metrics[0], 4), attrs(&out.metrics[2], 4)), ("gold", json!({"room": "a"}), json!({"plan": "pro"})));
        assert_eq!(out.metrics[2].ts, 1_766_534_400_000);
    }

    fn sum_point(name: &str, temporality: i32, monotonic: bool, start: u64, time: u64, value: &str) -> pb::MetricsRequest {
        let text = format!(
            r#"{{"resourceMetrics":[{{"resource":{{"attributes":[{{"key":"service.name","value":{{"stringValue":"api"}}}},{{"key":"host.name","value":{{"stringValue":"h1"}}}}]}},
               "scopeMetrics":[{{"scope":{{"name":"m"}},"metrics":[{{"name":"{name}","unit":"1","sum":{{"aggregationTemporality":{temporality},"isMonotonic":{monotonic},
               "dataPoints":[{{"attributes":[{{"key":"http.route","value":{{"stringValue":"/x"}}}}],"startTimeUnixNano":"{start}","timeUnixNano":"{time}",{value}}}]}}}}]}}]}}]}}"#
        );
        let (p, j) = proto_and_json::<pb::MetricsRequest>(&text);
        // (not ==: one of the values fed through here is NaN)
        assert_eq!(format!("{p:?}"), format!("{j:?}"));
        p
    }

    #[test]
    fn cumulative_counters_become_deltas() {
        let since = T0 + 10_000_000_000;
        let mut d = Deltas::new(since);
        let mut feed = |name: &str, temporality: i32, monotonic: bool, start: u64, time: u64, value: &str| {
            let mut out = Out::default();
            map_metrics(&sum_point(name, temporality, monotonic, start, time, value), NOW, &mut d, &mut out);
            assert_eq!(out.rejected, 0);
            out.metrics.iter().map(|r| (r.s(0).to_string(), r.n(3).unwrap(), r.ts)).collect::<Vec<_>>()
        };
        let s = 1_000_000_000u64;
        // a counter that was running before this server started: its first point is only the baseline
        assert_eq!(feed("reqs", CUMULATIVE, true, T0, T0 + 20 * s, r#""asInt":"100""#), []);
        assert_eq!(feed("reqs", CUMULATIVE, true, T0, T0 + 30 * s, r#""asInt":"130""#), [("reqs".to_string(), 30.0, 1_766_534_430_000)]);
        assert_eq!(feed("reqs", CUMULATIVE, true, T0, T0 + 40 * s, r#""asInt":130"#), [("reqs".to_string(), 0.0, 1_766_534_440_000)]);
        // the same point again (an exporter retry) adds nothing
        assert_eq!(feed("reqs", CUMULATIVE, true, T0, T0 + 40 * s, r#""asInt":"130""#), []);
        // the process restarted: the counter starts from zero, and all of it is new
        assert_eq!(feed("reqs", CUMULATIVE, true, T0 + 45 * s, T0 + 50 * s, r#""asInt":"7""#), [("reqs".to_string(), 7.0, 1_766_534_450_000)]);
        // a reset the sender does not announce with a new start time
        assert_eq!(feed("reqs", CUMULATIVE, true, T0 + 45 * s, T0 + 55 * s, r#""asDouble":2.5"#), [("reqs".to_string(), 2.5, 1_766_534_455_000)]);
        assert_eq!(feed("reqs", CUMULATIVE, true, T0 + 45 * s, T0 + 58 * s, r#""asDouble":4"#), [("reqs".to_string(), 1.5, 1_766_534_458_000)]);
        // a series born after the server: the first point is all increase
        assert_eq!(feed("jobs", CUMULATIVE, true, since + s, since + 2 * s, r#""asInt":"5""#), [("jobs".to_string(), 5.0, 1_766_534_412_000)]);
        assert_eq!(feed("jobs", CUMULATIVE, true, since + s, since + 3 * s, r#""asInt":"9""#), [("jobs".to_string(), 4.0, 1_766_534_413_000)]);
        // delta sums and up-down counters are stored as they come
        assert_eq!(feed("d", DELTA, true, T0, T0 + s, r#""asInt":"3""#), [("d".to_string(), 3.0, 1_766_534_401_000)]);
        assert_eq!(feed("d", DELTA, true, T0 + s, T0 + 2 * s, r#""asInt":"3""#), [("d".to_string(), 3.0, 1_766_534_402_000)]);
        assert_eq!(feed("queue", CUMULATIVE, false, T0, T0 + s, r#""asInt":"-4""#), [("queue".to_string(), -4.0, 1_766_534_401_000)]);
    }

    #[test]
    fn metric_rows_carry_host_service_and_tags() {
        let mut out = Out::default();
        map_metrics(&sum_point("d", DELTA, true, T0, T0 + 1, r#""asDouble":1.5"#), NOW, &mut Deltas::new(0), &mut out);
        let r = &out.metrics[0];
        assert_eq!((r.s(0), r.s(1), r.s(2), r.n(3)), ("d", "h1", "api", Some(1.5)));
        assert_eq!(attrs(r, 4), json!({"http": {"route": "/x"}}));
        // a point with no value, or one that is not a number, is rejected and reported
        let mut out = Out::default();
        map_metrics(&sum_point("d", DELTA, true, T0, T0 + 1, r#""asDouble":"NaN""#), NOW, &mut Deltas::new(0), &mut out);
        map_metrics(&sum_point("d", DELTA, true, T0, T0 + 1, r#""flags":0"#), NOW, &mut Deltas::new(0), &mut out);
        assert_eq!((out.metrics.len(), out.rejected), (0, 2));
        // "no recorded value" marks the end of a series: nothing to store, nothing wrong
        let mut out = Out::default();
        map_metrics(&sum_point("d", DELTA, true, T0, T0 + 1, r#""flags":1"#), NOW, &mut Deltas::new(0), &mut out);
        assert_eq!((out.metrics.len(), out.rejected), (0, 0));
    }

    #[test]
    fn histogram_quantiles() {
        let b = [10.0, 20.0, 50.0];
        assert_eq!(hist_quantile(0.5, &b, &[0, 10, 10, 0], None, None), Some(20.0));
        assert_eq!(hist_quantile(0.95, &b, &[0, 10, 10, 0], None, None), Some(47.0));
        assert_eq!(hist_quantile(0.25, &b, &[0, 10, 10, 0], None, None), Some(15.0));
        // the first bucket starts at zero (or at min), the last one ends at max (or stays at its lower bound)
        assert_eq!(hist_quantile(0.5, &b, &[4, 0, 0, 0], None, None), Some(5.0));
        assert_eq!(hist_quantile(0.5, &b, &[4, 0, 0, 0], Some(8.0), None), Some(9.0));
        assert_eq!(hist_quantile(0.99, &b, &[0, 0, 0, 5], None, None), Some(50.0));
        assert_eq!(hist_quantile(0.5, &b, &[0, 0, 0, 4], None, Some(90.0)), Some(70.0));
        // min and max tighten the bucket the value falls in
        assert_eq!(hist_quantile(1.0, &b, &[0, 10, 0, 0], Some(12.0), Some(14.0)), Some(14.0));
        assert_eq!(hist_quantile(0.5, &b, &[0, 0, 0, 0], None, None), None);
        assert_eq!(hist_quantile(0.5, &b, &[1, 2], None, None), None);
        assert_eq!(hist_quantile(0.5, &[], &[6], Some(2.0), Some(4.0)), Some(3.0));
    }

    fn hist(temporality: i32, start: u64, time: u64, count: u64, sum: f64, buckets: [u64; 4]) -> pb::MetricsRequest {
        let text = format!(
            r#"{{"resourceMetrics":[{{"scopeMetrics":[{{"metrics":[{{"name":"http.server.request.duration","histogram":{{"aggregationTemporality":{temporality},
               "dataPoints":[{{"startTimeUnixNano":"{start}","timeUnixNano":"{time}","count":"{count}","sum":{sum},
               "bucketCounts":["{}","{}",{},{}],"explicitBounds":[10,20,50],"min":11,"max":45}}]}}}}]}}]}}]}}"#,
            buckets[0], buckets[1], buckets[2], buckets[3]
        );
        let (p, j) = proto_and_json::<pb::MetricsRequest>(&text);
        assert!(p == j);
        p
    }

    #[test]
    fn histograms_become_count_sum_and_percentiles() {
        let rows = |req: &pb::MetricsRequest, d: &mut Deltas| {
            let mut out = Out::default();
            map_metrics(req, NOW, d, &mut out);
            out.metrics.iter().map(|r| (r.s(0).trim_start_matches("http.server.request.duration").to_string(), (r.n(3).unwrap() * 1e9).round() / 1e9)).collect::<Vec<_>>()
        };
        let named = |v: &[(&str, f64)]| v.iter().map(|(n, x)| (n.to_string(), *x)).collect::<Vec<_>>();
        let mut d = Deltas::new(T0);
        assert_eq!(rows(&hist(DELTA, T0, T0 + 1, 20, 500.0, [0, 10, 10, 0]), &mut d), named(&[(".count", 20.0), (".sum", 500.0), (".p50", 20.0), (".p95", 42.5), (".p99", 44.5)]));
        // cumulative: each point reports what was added since the one before, and the
        // percentiles describe those observations only
        assert_eq!(rows(&hist(CUMULATIVE, T0 - 5, T0 + 10, 20, 500.0, [0, 10, 10, 0]), &mut d), []);
        assert_eq!(rows(&hist(CUMULATIVE, T0 - 5, T0 + 20, 30, 620.0, [0, 20, 10, 0]), &mut d), named(&[(".count", 10.0), (".sum", 120.0), (".p50", 15.5), (".p95", 19.55), (".p99", 19.91)]));
        // nothing new: count and sum say so, and there is no distribution to describe
        assert_eq!(rows(&hist(CUMULATIVE, T0 - 5, T0 + 30, 30, 620.0, [0, 20, 10, 0]), &mut d), named(&[(".count", 0.0), (".sum", 0.0)]));
        // reset
        assert_eq!(rows(&hist(CUMULATIVE, T0 + 35, T0 + 40, 4, 60.0, [0, 4, 0, 0]), &mut d)[..2], named(&[(".count", 4.0), (".sum", 60.0)])[..]);
        // a point with thousands of buckets is refused rather than remembered
        let mut big = hist(DELTA, T0, T0 + 50, 1, 1.0, [0, 1, 0, 0]);
        big.resource_metrics[0].scope_metrics[0].metrics[0].histogram.as_mut().unwrap().data_points[0].bucket_counts = vec![0; MAX_BUCKETS + 1];
        let mut out = Out::default();
        map_metrics(&big, NOW, &mut d, &mut out);
        assert_eq!((out.metrics.len(), out.rejected), (0, 1));
    }

    #[test]
    fn summaries_and_exponential_histograms() {
        let text = format!(
            r#"{{"resourceMetrics":[{{"scopeMetrics":[{{"metrics":[
              {{"name":"gc","summary":{{"dataPoints":[{{"startTimeUnixNano":"{s}","timeUnixNano":"{t}","count":"4","sum":2.5,
                 "quantileValues":[{{"quantile":0,"value":0.1}},{{"quantile":0.5,"value":0.4}},{{"quantile":0.999,"value":1.9}},{{"quantile":1,"value":2}}]}}]}}}},
              {{"name":"lat","exponentialHistogram":{{"aggregationTemporality":1,"dataPoints":[{{"startTimeUnixNano":"{s}","timeUnixNano":"{t}","count":"3","sum":12,"scale":3,
                 "zeroCount":"0","positive":{{"offset":4,"bucketCounts":["1","2"]}}}}]}}}},
              {{"name":"temp","gauge":{{"dataPoints":[{{"timeUnixNano":"{t}","asDouble":21.5}},{{"timeUnixNano":"{t}","asInt":"-3"}}]}}}}
            ]}}]}}]}}"#,
            s = T0 + 1,
            t = T0 + 2
        );
        let (p, j) = proto_and_json::<pb::MetricsRequest>(&text);
        assert!(p == j);
        let mut out = Out::default();
        map_metrics(&p, NOW, &mut Deltas::new(T0), &mut out);
        let got: Vec<(&str, f64)> = out.metrics.iter().map(|r| (r.s(0), r.n(3).unwrap())).collect();
        assert_eq!(got, [("gc.min", 0.1), ("gc.p50", 0.4), ("gc.p99.9", 1.9), ("gc.max", 2.0), ("gc.count", 4.0), ("gc.sum", 2.5), ("lat.count", 3.0), ("lat.sum", 12.0), ("temp", 21.5), ("temp", -3.0)]);
        assert_eq!(out.metrics[0].s(2), "unknown");
    }

    #[test]
    fn dotted_keys_nest_and_collisions_keep_both() {
        let mut o = Obj::default();
        o.put("http.route", json!("/x"));
        o.put("http", json!("1.1"));
        o.put("a", json!(1));
        o.put("a.b", json!(2));
        o.put("trailing.", json!(3));
        assert!(o.has("http.route") && o.has("a") && !o.has("http.method") && !o.has("a.b.c"));
        let Val::J(Some(s)) = o.finish() else { panic!() };
        assert_eq!(serde_json::from_str::<J>(&s).unwrap(), json!({"http": {"route": "/x", "_value": "1.1"}, "a": {"_value": 1, "b": 2}, "trailing.": 3}));
        assert!(matches!(Obj::default().finish(), Val::J(None)));
        // an absurd key is not worth a place in the row
        let mut o = Obj::default();
        o.put(&"k".repeat(MAX_ATTR_KEY + 1), json!(1));
        assert!(matches!(o.finish(), Val::J(None)));
    }

    #[test]
    fn times_ids_and_bytes() {
        assert_eq!(ms(T0, NOW), 1_766_534_400_000);
        assert_eq!(ms(0, NOW), NOW);
        // a clock an hour ahead must not put rows in the future
        assert_eq!(ms(T0 + 3_600_000_000_000, NOW), NOW);
        assert_eq!(hex(&[0; 8]), None);
        assert_eq!(hex(&[0x0f, 0xa0]).as_deref(), Some("0fa0"));
        assert_eq!(b64_encode(b"hello!!"), "aGVsbG8hIQ==");
        assert_eq!(b64_decode("aGVsbG8hIQ=="), b"hello!!");
        assert_eq!(b64_decode("aGVsbG8hIQ"), b"hello!!");
        assert_eq!(url_host("https://user:pw@api.stripe.com:443/v1?x=1"), "api.stripe.com");
        assert_eq!(url_host("redis.internal"), "redis.internal");
    }

    #[test]
    fn bad_payloads_and_gzip() {
        let d = Mutex::new(Deltas::new(0));
        let f = convert(Signal::Traces, Enc::Proto, false, Bytes::from_static(&[0x0a, 0xff, 0xff]), NOW, &d).err().unwrap();
        assert_eq!((f.0, f.1), (StatusCode::BAD_REQUEST, INVALID_ARGUMENT));
        let f = convert(Signal::Traces, Enc::Json, false, Bytes::from_static(b"{\"resourceSpans\": 5}"), NOW, &d).err().unwrap();
        assert_eq!(f.0, StatusCode::BAD_REQUEST);
        let f = convert(Signal::Logs, Enc::Json, true, Bytes::from_static(b"not gzip"), NOW, &d).err().unwrap();
        assert_eq!(f.0, StatusCode::BAD_REQUEST);
        // an empty export is a success
        assert!(convert(Signal::Metrics, Enc::Proto, false, Bytes::new(), NOW, &d).is_ok());
        assert!(convert(Signal::Metrics, Enc::Json, false, Bytes::from_static(b"{}"), NOW, &d).is_ok());

        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(LOGS_JSON.as_bytes()).unwrap();
        let out = convert(Signal::Logs, Enc::Json, true, Bytes::from(gz.finish().unwrap()), NOW, &d).unwrap();
        assert_eq!(out.logs.len(), 4);
        // a small body that inflates past the limit is refused, not buffered
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let zeros = vec![0u8; 1 << 20];
        for _ in 0..33 {
            gz.write_all(&zeros).unwrap();
        }
        let f = convert(Signal::Logs, Enc::Json, true, Bytes::from(gz.finish().unwrap()), NOW, &d).err().unwrap();
        assert_eq!(f.0, StatusCode::PAYLOAD_TOO_LARGE);
    }

    async fn body_of(r: Response) -> (StatusCode, String, Vec<u8>) {
        let (parts, body) = r.into_parts();
        let ct = parts.headers.get(header::CONTENT_TYPE).unwrap().to_str().unwrap().to_string();
        (parts.status, ct, axum::body::to_bytes(body, 1 << 20).await.unwrap().to_vec())
    }

    #[tokio::test]
    async fn responses_use_the_request_encoding() {
        let (status, ct, body) = body_of(success(Enc::Proto, Signal::Traces, 0, "")).await;
        assert_eq!((status, ct.as_str(), body.len()), (StatusCode::OK, "application/x-protobuf", 0));
        let (_, ct, body) = body_of(success(Enc::Json, Signal::Logs, 0, "")).await;
        assert_eq!((ct.as_str(), body.as_slice()), ("application/json", &b"{}"[..]));

        let (status, _, body) = body_of(success(Enc::Proto, Signal::Traces, 3, "span without a start time")).await;
        let r = pb::ExportResponse::decode(body.as_slice()).unwrap();
        assert_eq!((status, r.partial_success), (StatusCode::OK, Some(pb::PartialSuccess { rejected: 3, error_message: "span without a start time".into() })));
        // by hand: field 1 (partial_success) { field 1 varint 3, field 2 string }
        assert_eq!(body[..4], [0x0a, 2 + 2 + 25, 0x08, 3]);
        let (_, _, body) = body_of(success(Enc::Json, Signal::Metrics, 2, "x")).await;
        assert_eq!(serde_json::from_slice::<J>(&body).unwrap(), json!({"partialSuccess": {"rejectedDataPoints": "2", "errorMessage": "x"}}));
        let (_, _, body) = body_of(success(Enc::Json, Signal::Logs, 1, "x")).await;
        assert_eq!(serde_json::from_slice::<J>(&body).unwrap()["partialSuccess"]["rejectedLogRecords"], json!("1"));
        let (_, _, body) = body_of(success(Enc::Json, Signal::Traces, 1, "x")).await;
        assert_eq!(serde_json::from_slice::<J>(&body).unwrap()["partialSuccess"]["rejectedSpans"], json!("1"));

        let r = failure(Enc::Proto, Fail(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE, "busy".into()));
        assert_eq!(r.headers().get(header::RETRY_AFTER).unwrap(), "5");
        let (status, _, body) = body_of(r).await;
        assert_eq!((status, pb::Status::decode(body.as_slice()).unwrap()), (StatusCode::SERVICE_UNAVAILABLE, pb::Status { code: 14, message: "busy".into() }));
        let (status, ct, body) = body_of(failure(Enc::Json, Fail(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, "invalid JSON".into()))).await;
        assert_eq!((status, ct.as_str(), serde_json::from_slice::<J>(&body).unwrap()), (StatusCode::BAD_REQUEST, "application/json", json!({"code": 3, "message": "invalid JSON"})));
    }

    /// `cargo test --release ten_thousand_spans -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn ten_thousand_spans() {
        let kv = |k: &str, v: pb::AnyValue| pb::KeyValue { key: k.into(), value: Some(v) };
        let s = |v: &str| pb::AnyValue { string_value: Some(v.into()), ..Default::default() };
        let i = |v: i64| pb::AnyValue { int_value: Some(v), ..Default::default() };
        let spans: Vec<pb::Span> = (0..10_000u64)
            .map(|n| pb::Span {
                parent_span_id: vec![],
                trace_id: (n as u128 + 1).to_be_bytes().to_vec(),
                span_id: (n + 1).to_be_bytes().to_vec(),
                name: format!("GET /api/v1/items/{{id}}/{}", n % 40),
                kind: if n % 3 == 0 { KIND_CLIENT } else { KIND_SERVER },
                start_time_unix_nano: T0 + n * 1_000_000,
                end_time_unix_nano: T0 + n * 1_000_000 + 42_000_000,
                attributes: vec![
                    kv("http.request.method", s("GET")),
                    kv("http.route", s(&format!("/api/v1/items/{{id}}/{}", n % 40))),
                    kv("http.response.status_code", i(if n % 50 == 0 { 500 } else { 200 })),
                    kv("url.path", s(&format!("/api/v1/items/{n}"))),
                    kv("url.scheme", s("https")),
                    kv("server.address", s("api.example.com")),
                    kv("server.port", i(443)),
                    kv("network.protocol.version", s("1.1")),
                    kv("user_agent.original", s("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15")),
                    kv("client.address", s("203.0.113.7")),
                ],
                events: vec![],
                status: None,
            })
            .collect();
        let req = pb::TracesRequest { resource_spans: vec![pb::ResourceSpans { resource: Some(pb::Resource { attributes: vec![kv("service.name", s("bench")), kv("host.name", s("h1"))] }), scope_spans: vec![pb::ScopeSpans { spans }] }] };
        let proto = Bytes::from(req.encode_to_vec());
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&proto).unwrap();
        let gz = Bytes::from(gz.finish().unwrap());
        let d = Mutex::new(Deltas::new(0));
        for (label, body, zipped) in [("protobuf", &proto, false), ("protobuf+gzip", &gz, true)] {
            let mut best = f64::MAX;
            for _ in 0..20 {
                let t = std::time::Instant::now();
                let out = convert(Signal::Traces, Enc::Proto, zipped, body.clone(), NOW, &d).unwrap();
                assert_eq!(out.requests.len(), 10_000);
                best = best.min(t.elapsed().as_secs_f64() * 1000.0);
            }
            println!("10k spans, {label}: {} bytes, decode + map {best:.2} ms ({:.2} µs/span)", body.len(), best * 1000.0 / 10_000.0);
        }
    }
}
