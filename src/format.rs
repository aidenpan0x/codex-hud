//! Shared formatting and fallback rules for the native and pane status lines.
use crate::{metrics::Display, wire::Metrics};

pub(crate) fn number<T: ToString>(n: Option<T>) -> String {
    n.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
}

pub(crate) fn percent(n: Option<u8>, unit: &str) -> String {
    number(n.map(|n| format!("{n}% {unit}")))
}

pub(crate) fn count(n: u64, unit: &str) -> String {
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

pub(crate) fn tokens(n: Option<u64>) -> String {
    number(n.map(|n| match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{}k", (n + 500) / 1000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }))
}

/// A pane has a cell budget. The native line uses full token counts.
pub(crate) fn context_text(metrics: &Metrics, display: &Display, width: Option<usize>) -> String {
    let used = metrics.context_used_pct;
    let session = metrics.session.as_deref();
    let current = session.and_then(|s| s.context_tokens);
    let window = session.and_then(|s| s.context_window);
    let mode = display.context_value.as_str();
    let Some(current) = current else {
        return match mode {
            "remaining" => percent(used.map(|p| 100u8.saturating_sub(p)), "left"),
            "both" if width.is_some_and(|w| w >= 21) && window.is_some() => format!(
                "{} (—/{})",
                number(used.map(|p| format!("{p}%"))),
                tokens(window)
            ),
            _ => percent(used, "used"),
        };
    };
    let exact = || match window {
        Some(size) => format!("{current}/{size} tokens"),
        None => format!("{current} tokens"),
    };
    let Some(p) = used else { return exact() };
    match mode {
        "remaining" => percent(Some(100u8.saturating_sub(p)), "left"),
        "tokens" => exact(),
        "both" if width.is_none() => format!("{p}% used {}", exact()),
        "both" if width.is_some_and(|w| w >= 21) => {
            format!("{p}% ({}/{})", tokens(Some(current)), tokens(window))
        }
        _ => percent(Some(p), "used"),
    }
}
