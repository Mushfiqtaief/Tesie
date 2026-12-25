use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tracing::field::{Field, Visit};
use tracing::Level;
use tracing_subscriber::layer::Context;
use tracing_subscriber::Layer;

/// Maximum number of runtime system / TesieCore / action log entries kept in memory.
pub const MAX_SYSTEM_LOGS: usize = 2_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SystemLogEntry {
    pub id: u64,
    pub timestamp: i64,
    pub level: String,
    pub source: String,
    pub trigger: String,
    pub target: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SystemLogSummary {
    pub total: usize,
    pub error: usize,
    pub warn: usize,
    pub info: usize,
    pub tesie_core: usize,
    pub manual: usize,
    pub auto: usize,
}

#[derive(Debug, Default)]
struct SystemLogState {
    next_id: u64,
    entries: VecDeque<SystemLogEntry>,
}

/// Thread-safe bounded ring buffer holding runtime application, action, and TesieCore logs.
#[derive(Debug)]
pub struct SystemLogBuffer {
    cap: usize,
    inner: Mutex<SystemLogState>,
}

impl Default for SystemLogBuffer {
    fn default() -> Self {
        Self::with_capacity(MAX_SYSTEM_LOGS)
    }
}

impl SystemLogBuffer {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            cap: cap.max(16),
            inner: Mutex::new(SystemLogState {
                next_id: 1,
                entries: VecDeque::with_capacity(cap.min(MAX_SYSTEM_LOGS)),
            }),
        }
    }

    pub fn push(
        &self,
        level: &str,
        source: &str,
        trigger: &str,
        target: &str,
        message: impl Into<String>,
        fields: Option<Map<String, Value>>,
    ) {
        let msg = message.into();
        let trimmed_msg = msg.trim();
        if trimmed_msg.is_empty() {
            return;
        }
        let timestamp = now_epoch_ms();
        let norm_level = normalize_level(level);
        let norm_source = normalize_token(source, "system");
        let norm_trigger = normalize_token(trigger, "system");
        let clean_fields = fields.filter(|m| !m.is_empty());

        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let id = guard.next_id;
        guard.next_id = guard.next_id.saturating_add(1);
        if guard.entries.len() >= self.cap {
            guard.entries.pop_front();
        }
        guard.entries.push_back(SystemLogEntry {
            id,
            timestamp,
            level: norm_level,
            source: norm_source,
            trigger: norm_trigger,
            target: target.trim().to_string(),
            message: trimmed_msg.to_string(),
            fields: clean_fields,
        });
    }

    /// Query the ring buffer. `after_id` switches to *incremental* mode: only
    /// entries newer than it are returned, oldest-first, so a console view can
    /// tail the stream without re-downloading the whole buffer each poll.
    pub fn query(
        &self,
        level: Option<&str>,
        source: Option<&str>,
        trigger: Option<&str>,
        q: Option<&str>,
        after_id: Option<u64>,
        limit: usize,
    ) -> (Vec<SystemLogEntry>, SystemLogSummary) {
        let level_f = level.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
        let source_f = source.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
        let trigger_f = trigger
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let q_f = q.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
        let max_rows = limit.clamp(1, MAX_SYSTEM_LOGS);

        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        let mut summary = SystemLogSummary {
            total: guard.entries.len(),
            ..Default::default()
        };
        for entry in &guard.entries {
            match entry.level.as_str() {
                "error" => summary.error += 1,
                "warn" => summary.warn += 1,
                "info" => summary.info += 1,
                _ => {}
            }
            if entry.source == "tesie_core" {
                summary.tesie_core += 1;
            }
            match entry.trigger.as_str() {
                "manual" => summary.manual += 1,
                "auto" => summary.auto += 1,
                _ => {}
            }
        }

        let matches = |entry: &SystemLogEntry| -> bool {
            if let Some(ref lf) = level_f
                && entry.level != *lf
            {
                return false;
            }
            if let Some(ref sf) = source_f
                && entry.source != *sf
            {
                return false;
            }
            if let Some(ref tf) = trigger_f
                && entry.trigger != *tf
            {
                return false;
            }
            if let Some(ref qstr) = q_f {
                let in_msg = entry.message.to_ascii_lowercase().contains(qstr);
                let in_target = entry.target.to_ascii_lowercase().contains(qstr);
                let in_source = entry.source.to_ascii_lowercase().contains(qstr);
                let in_fields = entry.fields.as_ref().is_some_and(|m| {
                    m.iter().any(|(k, v)| {
                        k.to_ascii_lowercase().contains(qstr)
                            || value_preview(v).to_ascii_lowercase().contains(qstr)
                    })
                });
                if !in_msg && !in_target && !in_source && !in_fields {
                    return false;
                }
            }
            true
        };

        let mut matched = Vec::with_capacity(max_rows.min(guard.entries.len()));
        if let Some(after) = after_id {
            for entry in guard.entries.iter() {
                if entry.id <= after {
                    continue;
                }
                if !matches(entry) {
                    continue;
                }
                matched.push(entry.clone());
                if matched.len() >= max_rows {
                    break;
                }
            }
        } else {
            for entry in guard.entries.iter().rev() {
                if !matches(entry) {
                    continue;
                }
                matched.push(entry.clone());
                if matched.len() >= max_rows {
                    break;
                }
            }
        }

        (matched, summary)
    }

    pub fn clear(&self) -> usize {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let count = guard.entries.len();
        guard.entries.clear();
        count
    }
}

static GLOBAL_SYSTEM_LOGS: OnceLock<SystemLogBuffer> = OnceLock::new();

pub fn global_system_logs() -> &'static SystemLogBuffer {
    GLOBAL_SYSTEM_LOGS.get_or_init(SystemLogBuffer::default)
}

pub fn record_system_log(
    level: &str,
    source: &str,
    trigger: &str,
    target: &str,
    message: impl Into<String>,
    fields: Option<Map<String, Value>>,
) {
    global_system_logs().push(level, source, trigger, target, message, fields);
}

#[derive(Debug, Clone, PartialEq)]
struct ParsedCoreLogLine {
    level: String,
    message: String,
    fields: Option<Map<String, Value>>,
}

fn parse_core_log_line(stream: &str, raw_line: &str) -> Option<ParsedCoreLogLine> {
    let stripped = strip_ansi_sequences(raw_line);
    let line = stripped.trim();
    if line.is_empty() {
        return None;
    }

    let default_level = if stream.eq_ignore_ascii_case("stderr") {
        "warn"
    } else {
        "info"
    };

    // Format 1 (Mihomo / logrus bracketed): `INFO[0001] ...`, `WARN[0001] ...`, `ERRO[0001] ...`
    if let Some((bracket_level, rest)) = parse_bracketed_logrus_prefix(line) {
        return Some(ParsedCoreLogLine {
            level: bracket_level.to_string(),
            message: rest.to_string(),
            fields: None,
        });
    }

    // Format 2 (Mihomo logfmt): `time="..." level=info msg="..." key=val`
    if line.contains("level=") || line.contains("msg=") {
        let pairs = parse_logfmt_pairs(line);
        if !pairs.is_empty() {
            let mut level = default_level.to_string();
            let mut msg = String::new();
            let mut extra = Map::new();
            for (k, v) in pairs {
                match k.as_str() {
                    "time" => {}
                    "level" => level = normalize_level(&v),
                    "msg" | "message" => msg = v,
                    _ => {
                        extra.insert(k, Value::String(v));
                    }
                }
            }
            if msg.is_empty() {
                msg = line.to_string();
            }
            return Some(ParsedCoreLogLine {
                level,
                message: msg,
                fields: (!extra.is_empty()).then_some(extra),
            });
        }
    }

    let inferred_level = if line.starts_with("ERRO") || line.contains("fatal:") || line.contains("panic:") {
        "error"
    } else {
        default_level
    };
    Some(ParsedCoreLogLine {
        level: inferred_level.to_string(),
        message: line.to_string(),
        fields: None,
    })
}

pub fn record_core_log_line(stream: &str, raw_line: &str) {
    if let Some(parsed) = parse_core_log_line(stream, raw_line) {
        let target = if stream.eq_ignore_ascii_case("stderr") {
            "tesie_core::stderr"
        } else {
            "tesie_core::stdout"
        };
        record_system_log(
            &parsed.level,
            "tesie_core",
            "core",
            target,
            parsed.message,
            parsed.fields,
        );
    }
}

/// Tracing subscriber layer that forwards Tesie runtime events and errors into [`global_system_logs`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemLogLayer;

impl SystemLogLayer {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Default)]
struct TracingFieldVisitor {
    message: Option<String>,
    log_source: Option<String>,
    log_trigger: Option<String>,
    fields: Map<String, Value>,
}

impl TracingFieldVisitor {
    fn push_value(&mut self, name: &str, val: Value) {
        match name {
            "message" => {
                self.message = Some(value_preview(&val));
            }
            "log_source" => {
                self.log_source = Some(value_preview(&val));
            }
            "log_trigger" => {
                self.log_trigger = Some(value_preview(&val));
            }
            _ => {
                self.fields.insert(name.to_string(), val);
            }
        }
    }
}

impl Visit for TracingFieldVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.push_value(field.name(), Value::String(format!("{value:?}")));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.push_value(field.name(), Value::String(value.to_string()));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.push_value(field.name(), Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.push_value(field.name(), Value::from(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.push_value(field.name(), Value::from(value));
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.push_value(field.name(), Value::String(value.to_string()));
    }
}

impl<S> Layer<S> for SystemLogLayer
where
    S: tracing::Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let target = meta.target();
        let level = *meta.level();

        if level == Level::TRACE {
            return;
        }
        // Keep WARN/ERROR from dependencies (sqlx, reqwest, tower_http, hyper) while
        // keeping INFO/DEBUG scoped to Tesie crates so routine HTTP noise never crowds the buffer.
        if !target.starts_with("tesie") && level > Level::WARN {
            return;
        }

        let mut visitor = TracingFieldVisitor::default();
        event.record(&mut visitor);

        let level_str = match level {
            Level::ERROR => "error",
            Level::WARN => "warn",
            Level::INFO => "info",
            Level::DEBUG | Level::TRACE => "debug",
        };

        let (default_source, default_trigger) = classify_target(target);
        let source = visitor.log_source.as_deref().unwrap_or(default_source);
        let trigger = visitor.log_trigger.as_deref().unwrap_or(default_trigger);
        let message = visitor
            .message
            .unwrap_or_else(|| meta.name().to_string());

        record_system_log(
            level_str,
            source,
            trigger,
            target,
            message,
            (!visitor.fields.is_empty()).then_some(visitor.fields),
        );
    }
}

fn classify_target(target: &str) -> (&'static str, &'static str) {
    if target.starts_with("tesie_proxy::unlimited") {
        ("warp", "auto")
    } else if target.starts_with("tesie_proxy") {
        ("proxy", "auto")
    } else if target.starts_with("tesie_providers") {
        ("provider", "auto")
    } else if target.starts_with("tesie_admin::updater") || target.contains("update") {
        ("updater", "manual")
    } else if target.starts_with("tesie_admin") {
        ("action", "manual")
    } else if target.starts_with("tesie_gateway") {
        ("gateway", "system")
    } else if target.starts_with("tesie::maintenance") {
        ("system", "auto")
    } else {
        ("system", "system")
    }
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn normalize_level(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "error" | "erro" | "fatal" | "panic" => "error".to_string(),
        "warn" | "warning" => "warn".to_string(),
        "debug" | "debu" | "trace" => "debug".to_string(),
        _ => "info".to_string(),
    }
}

fn normalize_token(raw: &str, fallback: &str) -> String {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty() {
        fallback.to_string()
    } else {
        clean
    }
}

fn value_preview(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn strip_ansi_sequences(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn parse_bracketed_logrus_prefix(line: &str) -> Option<(&'static str, &str)> {
    let prefixes = [
        ("ERRO[", "error"),
        ("FATA[", "error"),
        ("PANI[", "error"),
        ("WARN[", "warn"),
        ("INFO[", "info"),
        ("DEBU[", "debug"),
        ("TRAC[", "debug"),
    ];
    for (prefix, lvl) in prefixes {
        if let Some(after) = line.strip_prefix(prefix)
            && let Some(close_idx) = after.find(']')
        {
            let rest = after[close_idx + 1..].trim();
            if !rest.is_empty() {
                return Some((lvl, rest));
            }
        }
    }
    None
}

fn parse_logfmt_pairs(line: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        let key_start = i;
        while i < len && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len || bytes[i] != b'=' {
            while i < len && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            continue;
        }
        let key = line[key_start..i].to_string();
        i += 1; // skip '='
        if i >= len {
            break;
        }
        let val = if bytes[i] == b'"' {
            i += 1;
            let mut buf = String::new();
            while i < len {
                let b = bytes[i];
                if b == b'\\' && i + 1 < len {
                    let next = bytes[i + 1] as char;
                    match next {
                        'n' => buf.push('\n'),
                        'r' => buf.push('\r'),
                        't' => buf.push('\t'),
                        _ => buf.push(next),
                    }
                    i += 2;
                    continue;
                }
                if b == b'"' {
                    i += 1;
                    break;
                }
                let ch = line[i..].chars().next().unwrap_or(' ');
                buf.push(ch);
                i += ch.len_utf8();
            }
            buf
        } else {
            let val_start = i;
            while i < len && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            line[val_start..i].to_string()
        };
        if !key.is_empty() {
            out.push((key, val));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_caps_and_filters_newest_first() {
        let buf = SystemLogBuffer::with_capacity(20);
        for i in 0..30 {
            let lvl = if i % 5 == 0 { "warn" } else { "info" };
            let src = if i % 2 == 0 { "tesie_core" } else { "proxy" };
            let trig = if src == "tesie_core" { "core" } else { "auto" };
            buf.push(lvl, src, trig, "test::target", format!("event-{i}"), None);
        }

        let (all, summary) = buf.query(None, None, None, None, None, 50);
        assert_eq!(summary.total, 20);
        assert_eq!(all.len(), 20);
        assert_eq!(all[0].message, "event-29");
        assert_eq!(all[19].message, "event-10");

        let (warns, _) = buf.query(Some("warn"), Some("tesie_core"), None, Some("20"), None, 10);
        assert_eq!(warns.len(), 1);
        assert_eq!(warns[0].message, "event-20");

        let cleared = buf.clear();
        assert_eq!(cleared, 20);
        let (after, after_summary) = buf.query(None, None, None, None, None, 10);
        assert!(after.is_empty());
        assert_eq!(after_summary.total, 0);
    }

    #[test]
    fn parses_mihomo_logfmt_and_bracketed_lines() {
        let logfmt = parse_core_log_line(
            "stdout",
            "\x1b[33mtime=\"2026-12-06T01:55:00Z\" level=warning msg=\"dial tcp failed\" proxy=\"NODE - 1\"\x1b[0m",
        )
        .expect("parse logfmt");
        assert_eq!(logfmt.level, "warn");
        assert_eq!(logfmt.message, "dial tcp failed");
        assert_eq!(
            logfmt
                .fields
                .as_ref()
                .and_then(|m| m.get("proxy"))
                .and_then(Value::as_str),
            Some("NODE - 1")
        );

        let bracketed = parse_core_log_line(
            "stdout",
            "INFO[0001] RESTful API listening at: 127.0.0.1:29090",
        )
        .expect("parse bracketed");
        assert_eq!(bracketed.level, "info");
        assert_eq!(
            bracketed.message,
            "RESTful API listening at: 127.0.0.1:29090"
        );
    }

    #[test]
    fn incremental_query_returns_only_new_entries_oldest_first() {
        let buf = SystemLogBuffer::with_capacity(20);
        for i in 0..5 {
            buf.push("info", "warp", "auto", "tesie_proxy::unlimited", format!("w-{i}"), None);
        }
        let (first, _) = buf.query(None, None, None, None, None, 50);
        let newest_id = first[0].id;

        buf.push("warn", "warp", "auto", "tesie_proxy::unlimited", "w-5", None);
        buf.push("warn", "warp", "auto", "tesie_proxy::unlimited", "w-6", None);
        let (tail, _) = buf.query(None, None, None, None, Some(newest_id), 50);
        assert_eq!(tail.len(), 2);
        assert_eq!(tail[0].message, "w-5");
        assert_eq!(tail[1].message, "w-6");
        assert!(tail[0].id < tail[1].id);
    }
}
