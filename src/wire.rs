//! Newline-delimited v1 protocol for the private HUD sockets.
use serde::{Deserialize, Serialize};
use std::io::{Error, ErrorKind, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Launcher,
    Supervisor,
    Provider,
    Panel,
}

#[derive(Clone, Copy, Debug)]
pub enum Channel {
    Control,
    Data,
}

/// Register and Claim carry no identity. The supervisor uses the accepted
/// socket to identify the candidate and sends its decision on that socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    Register,
    Claim,
    Grant,
    Deny,
    Ready,
    Prepared,
    Release,
    Released,
    Attach,
    ProjectAttach(u64),
    Workspace(bool),
    Resume(u32),
    Resumed,
    Reserved(u64),
    ClientGone,
    Detached,
    Retained,
    Visibility(bool),
    SlowRegistration,
    Fault,
    End(u8),
    Receipt,
}

/// Identifies a data frame for ACK matching, never a control connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub connection: String,
    pub generation: u64,
    pub seq: u64,
}

pub type Ack = Key;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metrics {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_used_pct: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_5h_left_pct: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_week_left_pct: Option<u8>,
    /// Fractional usage in basis points, only sent when whole percentages lose precision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_5h_used_bps: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_week_used_bps: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_hit_pct: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_week_reset_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_5h_reset_at: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "named_group"
    )]
    pub session: Option<Box<Session>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "named_group"
    )]
    pub git: Option<Box<Git>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "named_group"
    )]
    pub history: Option<Box<History>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<serde_json::Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credits: Option<serde_json::Number>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Git {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ahead: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub behind: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub untracked: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insertions: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileChange>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_files: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileChange {
    pub name: String,
    pub added: u64,
    pub removed: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skill_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_results: Vec<ToolResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turns: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_since: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edits: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub searches: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dynamic: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compactions: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plans: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_budget: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolResult {
    pub tool: String,
    pub status: String,
    pub count: u64,
}

// Match the outer metrics object: nested metric groups must also be named.
fn named_group<'de, D, T>(d: D) -> std::result::Result<Option<Box<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Object<T> {
        #[serde(flatten)]
        group: T,
    }
    Ok(Some(Box::new(Object::<T>::deserialize(d)?.group)))
}

impl Metrics {
    fn safe_labels(&self) -> bool {
        let safe = |text: &Option<String>| text.as_deref().is_none_or(safe_field);
        self.session.as_ref().is_none_or(|s| {
            [
                &s.model,
                &s.effort,
                &s.project,
                &s.worktree,
                &s.name,
                &s.account_label,
                &s.headline,
            ]
            .into_iter()
            .all(safe)
                && [&s.cost_usd, &s.credits]
                    .into_iter()
                    .flatten()
                    .all(|n| n.as_f64().is_some_and(|f| f >= 0.0))
        }) && self
            .git
            .as_ref()
            .is_none_or(|g| safe(&g.branch) && g.files.iter().all(|f| safe_field(&f.name)))
            && self.history.as_ref().is_none_or(|h| {
                [&h.goal_status, &h.cli_version, &h.approval, &h.sandbox]
                    .into_iter()
                    .all(safe)
                    && h.skill_names
                        .iter()
                        .chain(&h.mcp_names)
                        .all(|s| safe_field(s))
                    && h.tool_results
                        .iter()
                        .all(|r| safe_field(&r.tool) && safe_field(&r.status))
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    #[serde(flatten)]
    pub key: Key,
    pub thread: String,
    pub collected_at: String,
    #[serde(deserialize_with = "metrics_object")]
    pub metrics: Metrics,
}

// Serde structs also accept positional arrays. Require names so adding
// metrics can never change the meaning of a positional value.
fn metrics_object<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Metrics, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Object {
        #[serde(flatten)]
        metrics: Metrics,
    }
    Ok(Object::deserialize(d)?.metrics)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Frame {
    Control { message: Control },
    Snapshot(Snapshot),
    Ack(Ack),
}

#[derive(Serialize, Deserialize)]
struct Envelope<T> {
    v: u8,
    #[serde(flatten)]
    frame: T,
}

fn invalid() -> Error {
    Error::new(ErrorKind::InvalidData, "invalid HUD frame")
}

const MAX_FRAME: usize = 64 * 1024;

pub fn authorize(role: Role, msg: &Control) -> Result<()> {
    use Control::*;
    match (role, msg) {
        (
            Role::Launcher,
            Release | Receipt | Attach | ProjectAttach(_) | Resume(_) | ClientGone,
        )
        | (
            Role::Supervisor,
            Grant | Deny | Reserved(_) | Resumed | Prepared | Released | Detached | Retained
            | Visibility(_) | SlowRegistration | End(_),
        )
        | (Role::Panel, Ready | Fault)
        | (Role::Provider, Register | Claim | Workspace(_) | Fault) => Ok(()),
        _ => Err(invalid()),
    }
}

fn safe_field(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(display_control)
}

pub(crate) fn display_control(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
}

impl Frame {
    fn validate(&self) -> Result<()> {
        let key = match self {
            Self::Control { .. } => return Ok(()),
            Self::Ack(key) => key,
            Self::Snapshot(snapshot) => {
                let m = &snapshot.metrics;
                let percentages = [
                    m.context_used_pct,
                    m.usage_5h_left_pct,
                    m.usage_week_left_pct,
                    m.cache_hit_pct,
                ];
                if !safe_field(&snapshot.thread)
                    || !m.safe_labels()
                    || !safe_field(&snapshot.collected_at)
                    || percentages.into_iter().flatten().any(|p| p > 100)
                    || [m.usage_5h_used_bps, m.usage_week_used_bps]
                        .into_iter()
                        .flatten()
                        .any(|p| p > 10_000)
                {
                    return Err(invalid());
                }
                &snapshot.key
            }
        };
        if !safe_field(&key.connection) {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut bytes =
            serde_json::to_vec(&Envelope { v: 1, frame: self }).map_err(|_| invalid())?;
        if bytes.len() >= MAX_FRAME {
            return Err(invalid());
        }
        bytes.push(b'\n');
        Ok(bytes)
    }
}

/// Default only checks framing and schema. For a live socket, use new with
/// the expected sender and discard the connection on any decoding error.
#[derive(Default)]
pub struct Decoder {
    pending: Vec<u8>,
    source: Option<(Channel, Role)>,
}

impl Decoder {
    pub fn new(channel: Channel, sender: Role) -> Self {
        Self {
            source: Some((channel, sender)),
            ..Self::default()
        }
    }

    fn decode(&self) -> Result<Frame> {
        let Envelope { v, frame }: Envelope<Frame> =
            serde_json::from_slice(&self.pending).map_err(|_| invalid())?;
        if v != 1 {
            return Err(invalid());
        }
        frame.validate()?;
        match (self.source, &frame) {
            (None, _)
            | (Some((Channel::Data, Role::Provider)), Frame::Snapshot(_))
            | (Some((Channel::Data, Role::Panel)), Frame::Ack(_)) => (),
            (Some((Channel::Control, role)), Frame::Control { message }) => {
                authorize(role, message)?
            }
            _ => return Err(invalid()),
        }
        Ok(frame)
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Frame>> {
        let mut frames = Vec::new();
        for &byte in bytes {
            if byte == b'\n' {
                frames.push(self.decode()?);
                self.pending.clear();
            } else {
                // Reserve one byte for the mandatory newline.
                if self.pending.len() >= MAX_FRAME - 1 {
                    return Err(invalid());
                }
                self.pending.push(byte);
            }
        }
        Ok(frames)
    }
}
