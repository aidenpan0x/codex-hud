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
    Release,
    Released,
    Visibility(bool),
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_hit_pct: Option<u8>,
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
        (Role::Launcher, Release | Receipt)
        | (Role::Supervisor, Grant | Deny | Released | Visibility(_) | End(_))
        | (Role::Panel, Ready | Fault)
        | (Role::Provider, Register | Claim | Fault) => Ok(()),
        _ => Err(invalid()),
    }
}

fn safe_field(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control)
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
                    || !safe_field(&snapshot.collected_at)
                    || percentages.into_iter().flatten().any(|p| p > 100)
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
