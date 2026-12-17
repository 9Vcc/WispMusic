//! Recent plugin log lines kept in memory, one buffer per plugin slug, for the settings log
//! viewer. The disk log still receives the same lines; this is the partition the UI reads.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub use wisp_plugin_api::LogLevel;

/// How many lines each plugin keeps before the oldest are dropped.
pub const CAPACITY: usize = 500;
/// How long a single kept line may be, in bytes; longer messages are shortened.
pub const MAX_LINE_BYTES: usize = 4096;

/// One log line a plugin wrote through the host import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginLogLine {
    /// Unix milliseconds when the host accepted the line.
    pub at_ms: u64,
    pub level: LogLevel,
    pub message: String,
}

static LOGS: OnceLock<Mutex<BTreeMap<String, VecDeque<PluginLogLine>>>> = OnceLock::new();

fn store() -> &'static Mutex<BTreeMap<String, VecDeque<PluginLogLine>>> {
    LOGS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Records one line for `slug`, dropping the oldest once its buffer is full. Empty slugs are
/// ignored (a host not yet named after its plugin has nowhere to put the line).
pub fn record(slug: &str, level: LogLevel, message: &str) {
    if slug.is_empty() {
        return;
    }
    let at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let message = shorten(message);
    let Ok(mut logs) = store().lock() else {
        return;
    };
    let queue = logs.entry(slug.to_owned()).or_default();
    if queue.len() >= CAPACITY {
        queue.pop_front();
    }
    queue.push_back(PluginLogLine {
        at_ms,
        level,
        message,
    });
}

/// A snapshot of the lines kept for `slug`, oldest first.
pub fn lines(slug: &str) -> Vec<PluginLogLine> {
    store()
        .lock()
        .ok()
        .and_then(|logs| {
            logs.get(slug)
                .map(|lines| lines.iter().cloned().collect::<Vec<_>>())
        })
        .unwrap_or_default()
}

/// Forgets the kept lines of `slug`.
pub fn clear(slug: &str) {
    if let Ok(mut logs) = store().lock() {
        logs.remove(slug);
    }
}

fn shorten(message: &str) -> String {
    if message.len() <= MAX_LINE_BYTES {
        return message.to_owned();
    }
    let mut end = MAX_LINE_BYTES;
    while end > 0 && !message.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &message[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_kept_per_plugin_and_bounded() {
        let slug = "logs-test-bounded";
        clear(slug);
        clear("logs-test-other");
        for index in 0..(CAPACITY + 5) {
            record(slug, LogLevel::Info, &format!("line {index}"));
        }
        record("logs-test-other", LogLevel::Warn, "other");
        let kept = lines(slug);
        assert_eq!(kept.len(), CAPACITY);
        assert_eq!(kept.first().expect("first").message, "line 5");
        assert_eq!(
            kept.last().expect("last").message,
            format!("line {}", CAPACITY + 4)
        );
        assert_eq!(lines("logs-test-other")[0].message, "other");
        clear(slug);
        assert!(lines(slug).is_empty());
        clear("logs-test-other");
        record("", LogLevel::Info, "ignored");
        assert!(lines("").is_empty());
    }

    #[test]
    fn long_messages_are_shortened_on_a_char_boundary() {
        let cut = shorten(&"é".repeat(MAX_LINE_BYTES));
        assert!(cut.ends_with('…'));
        assert!(cut.len() <= MAX_LINE_BYTES + "…".len());
        assert!(std::str::from_utf8(cut.as_bytes()).is_ok());
    }
}
