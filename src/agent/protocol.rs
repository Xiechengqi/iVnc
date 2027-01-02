use crate::compositor::{
    agent_seat::{ActionResult, AgentAction, LeaseEndReason},
    observer::{frame_scale, NormalizedRect, ObserverUpdate, Picture, SceneState},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub(crate) const WORKER_MESSAGE_LIMIT: usize = 64 * 1024;
pub(crate) const CLIENT_MESSAGE_LIMIT: usize = 16 * 1024 * 1024;
const PICTURE_HEADER_LIMIT: usize = 64 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ClientMessage {
    Acquire {
        id: u64,
    },
    Renew {
        id: u64,
    },
    Release {
        id: u64,
    },
    Act {
        id: u64,
        lease: u64,
        command: u64,
        frame: u64,
        #[serde(default, with = "crate::compositor::observer::uuid_option_serde")]
        focus: Option<uuid::Uuid>,
        action: AgentAction,
    },
    Fetch {
        id: u64,
        max_side: u32,
        region: Option<NormalizedRect>,
        /// A worker that does not know this field answers the other two.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exact: Option<Exact>,
    },
}

/// Pixels for a kept picture, without encoding loss.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Exact {
    pub region: NormalizedRect,
    /// Twice the density of the desktop, for the frame the model saw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharp: Option<u64>,
}

pub(crate) const WHOLE: NormalizedRect = NormalizedRect {
    x1: 0,
    y1: 0,
    x2: 1000,
    y2: 1000,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ServerMessage {
    AcquireResult {
        id: u64,
        lease: Option<u64>,
    },
    RenewResult {
        id: u64,
    },
    ReleaseResult {
        id: u64,
    },
    Error {
        id: u64,
        error: String,
    },
    Result {
        id: u64,
        command: u64,
        result: ActionResult,
    },
    Changed {
        frame: u64,
        width: u32,
        height: u32,
        scene: SceneState,
        last_change_age_ms: Option<u64>,
        #[serde(default)]
        last_click_reaction_age_ms: Option<u64>,
        #[serde(default)]
        last_click_effect_age_ms: Option<u64>,
        last_change_small: bool,
        #[serde(default)]
        last_change_share: f32,
        changed_since_fetch: Option<NormalizedRect>,
    },
    Preempted {
        lease: u64,
        command: Option<u64>,
        escape: bool,
    },
    StopRequested,
    LeaseEnded {
        lease: u64,
        reason: LeaseEndReason,
    },
    Cursor {
        x: u32,
        y: u32,
    },
    Closed,
}

impl ServerMessage {
    pub(crate) fn changed(update: &ObserverUpdate) -> Self {
        let age_ms = |at: std::time::Instant| at.elapsed().as_millis().min(u64::MAX as u128) as u64;
        Self::Changed {
            frame: update.frame,
            width: update.width,
            height: update.height,
            scene: update.scene.clone(),
            last_change_age_ms: update.last_change_at.map(age_ms),
            last_click_reaction_age_ms: update.last_click_reaction_at.map(age_ms),
            last_click_effect_age_ms: update.last_click_effect_at.map(age_ms),
            last_change_small: update.last_change_small,
            last_change_share: update.last_change_share,
            changed_since_fetch: update.changed_since_fetch,
        }
    }
}

fn default_scale() -> f64 {
    1.0
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct PictureHeader {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: u64,
    pub frame: u64,
    pub width: u32,
    pub height: u32,
    #[serde(default = "default_scale")]
    pub scale: f64,
    pub image_width: u32,
    pub image_height: u32,
    pub scene: SceneState,
}

pub(crate) fn encode_picture(id: u64, picture: &Picture) -> Result<Vec<u8>, String> {
    let header = PictureHeader {
        kind: "fetch_result".into(),
        id,
        frame: picture.frame,
        width: picture.width,
        height: picture.height,
        scale: picture.scale,
        image_width: picture.image_width,
        image_height: picture.image_height,
        scene: picture.scene.clone(),
    };
    let header = serde_json::to_vec(&header).map_err(|e| e.to_string())?;
    let header_len = u32::try_from(header.len()).map_err(|_| "picture header too large")?;
    let mut frame = Vec::with_capacity(4 + header.len() + picture.jpeg.len());
    frame.extend_from_slice(&header_len.to_be_bytes());
    frame.extend_from_slice(&header);
    frame.extend_from_slice(&picture.jpeg);
    Ok(frame)
}

pub(crate) fn decode_picture(bytes: &[u8]) -> Result<(PictureHeader, Arc<[u8]>), String> {
    if bytes.len() < 4 {
        return Err("short picture frame".into());
    }
    let header_len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if header_len == 0 || header_len > PICTURE_HEADER_LIMIT || header_len + 4 > bytes.len() {
        return Err("invalid picture header length".into());
    }
    let mut header: PictureHeader = serde_json::from_slice(&bytes[4..4 + header_len])
        .map_err(|_| "invalid picture header".to_string())?;
    if header.kind != "fetch_result" {
        return Err("invalid picture type".into());
    }
    header.scale = frame_scale(header.scale);
    Ok((header, Arc::from(&bytes[4 + header_len..])))
}

pub(crate) fn text<T: Serialize>(message: &T) -> Result<String, String> {
    serde_json::to_string(message).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::observer::ObserverUpdate;

    #[test]
    fn picture_scale_round_trips_and_defaults_for_older_workers() {
        for scale in [1.5, 2.0] {
            let mut picture = crate::agent::run::tests::picture(7);
            picture.scale = scale;
            let bytes = encode_picture(3, &picture).unwrap();
            let (header, jpeg) = decode_picture(&bytes).unwrap();
            assert_eq!(header.scale, scale);
            assert_eq!(jpeg, picture.jpeg);

            let mut old = serde_json::to_value(header).unwrap();
            old.as_object_mut().unwrap().remove("scale");
            let header: PictureHeader = serde_json::from_value(old).unwrap();
            assert_eq!(header.scale, 1.0);
        }
    }

    #[test]
    fn an_older_worker_answers_an_exact_request_with_the_whole_desktop() {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Older {
            Fetch {
                max_side: u32,
                region: Option<NormalizedRect>,
            },
        }
        let exact = Exact {
            region: NormalizedRect {
                x1: 1,
                y1: 2,
                x2: 3,
                y2: 4,
            },
            sharp: Some(7),
        };
        let message = text(&ClientMessage::Fetch {
            id: 1,
            max_side: 1920,
            region: Some(WHOLE),
            exact: Some(exact),
        })
        .unwrap();
        let Older::Fetch { max_side, region } = serde_json::from_str(&message).unwrap();
        assert_eq!((max_side, region), (1920, Some(WHOLE)));
        // And an older iVnc never asks for it.
        let older = r#"{"type":"fetch","id":1,"max_side":9,"region":null}"#;
        assert!(matches!(
            serde_json::from_str(older).unwrap(),
            ClientMessage::Fetch { exact: None, .. }
        ));
    }

    #[test]
    fn changed_message_carries_share_and_defaults_for_older_peers() {
        let update = ObserverUpdate {
            last_change_share: 0.25,
            last_click_reaction_at: Some(std::time::Instant::now()),
            ..ObserverUpdate::default()
        };
        let text = text(&ServerMessage::changed(&update)).unwrap();
        assert!(text.contains("\"last_change_share\":0.25"));

        let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(value["last_click_reaction_age_ms"].is_u64());
        for field in [
            "last_change_share",
            "last_click_reaction_age_ms",
            "last_click_effect_age_ms",
        ] {
            value.as_object_mut().unwrap().remove(field);
        }
        let message: ServerMessage = serde_json::from_value(value).unwrap();
        match message {
            ServerMessage::Changed {
                last_change_share,
                scene,
                last_click_reaction_age_ms,
                last_click_effect_age_ms,
                ..
            } => {
                assert_eq!(last_change_share, 0.0);
                assert_eq!(scene.cursor_shape, None);
                assert_eq!(last_click_reaction_age_ms, None);
                assert_eq!(last_click_effect_age_ms, None);
            }
            _ => panic!("wrong message"),
        }
    }
}
