//! Authoritative desktop geometry. Only console requests can change the selection.
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tokio::sync::oneshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub fn validate(self) -> Result<Self, String> {
        // Bound compositor buffers as well as individual axes (maximum 4K).
        if self.width < 320
            || self.height < 200
            || self.width > 7680
            || self.height > 4320
            || u64::from(self.width) * u64::from(self.height) > 3840 * 2160
            || self.width % 2 != 0
            || self.height % 2 != 0
        {
            return Err(
                "Use even dimensions, width 320–7680, height 200–4320, at most 8,294,400 pixels"
                    .into(),
            );
        }
        Ok(self)
    }
}

pub fn default_scale() -> f64 {
    1.0
}

/// One desktop selection. Physical dimensions also describe the encoder
/// source, while scale only affects the compositor's logical coordinate space.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Desktop {
    #[serde(flatten)]
    pub size: Size,
    #[serde(default = "default_scale")]
    pub scale: f64,
}

impl Desktop {
    pub fn new(width: u32, height: u32, scale: f64) -> Self {
        Self {
            size: Size::new(width, height),
            scale,
        }
    }

    pub fn validate(mut self) -> Result<Self, String> {
        self.size.validate()?;
        if !(1.0..=3.0).contains(&self.scale) {
            return Err("Interface scale must be between 1 and 3".into());
        }
        // Compare in wp_fractional_scale units, including exact minimum sizes.
        let units = (self.scale * 120.0).round() as u32;
        if self.size.width * 120 < 320 * units || self.size.height * 120 < 200 * units {
            return Err("Logical desktop size must be at least 320×200".into());
        }
        self.scale = f64::from(units) / 120.0;
        Ok(self)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct DisplayState {
    pub protocol: u8,
    /// Stable across reconnects, unique to this compositor lifetime.
    pub runtime: String,
    pub base: Desktop,
    pub fit: Option<String>,
    /// Changes only when desktop size or interface scale changes, never for an encoder rebuild.
    pub revision: u64,
    pub desktop: Size,
    pub scale: f64,
    pub encoded: Size,
    pub locked: bool,
    /// The whole requested selection while the current state is still in use.
    pub pending: Option<Desktop>,
    /// A previous resize failure is diagnostic state, not an HTTP request error.
    pub last_error: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Resize {
    Set {
        width: u32,
        height: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale: Option<f64>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "present_fit"
        )]
        fit: Option<String>,
        revision: u64,
    },
    Restore {
        base: bool,
        revision: u64,
    },
}

// Only omission means "save". Never turn an explicit null into a base write.
fn present_fit<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

pub struct ResizeRequest {
    pub target: Desktop,
    pub persist: bool,
    pub fit: Option<String>,
    reply: oneshot::Sender<Result<DisplayState, String>>,
}

struct Inner {
    state: DisplayState,
    queued: Option<ResizeRequest>,
}

pub struct DisplayController(Mutex<Inner>);

impl DisplayController {
    pub fn new(initial: Desktop, locked: bool) -> Self {
        Self(Mutex::new(Inner {
            state: DisplayState {
                protocol: 1,
                runtime: uuid::Uuid::new_v4().to_string(),
                base: initial,
                fit: None,
                revision: 1,
                desktop: initial.size,
                scale: initial.scale,
                encoded: initial.size,
                locked,
                pending: None,
                last_error: None,
            },
            queued: None,
        }))
    }

    pub fn snapshot(&self) -> DisplayState {
        self.0.lock().unwrap().state.clone()
    }

    /// Only authenticated HTTP management handlers call this. No DC resize path.
    pub fn request(
        &self,
        resize: Resize,
    ) -> Result<oneshot::Receiver<Result<DisplayState, String>>, (u16, String)> {
        let mut inner = self.0.lock().unwrap();
        if inner.state.locked {
            return Err((423, "Desktop size is locked by server configuration".into()));
        }
        let revision = match resize {
            Resize::Set { revision, .. } | Resize::Restore { revision, .. } => revision,
        };
        if revision != inner.state.revision || inner.state.pending.is_some() {
            return Err((
                409,
                "Desktop size changed or another change is pending; reload before applying".into(),
            ));
        }
        let (target, persist, fit) = match resize {
            Resize::Restore { base: true, .. } => (inner.state.base, false, None),
            Resize::Restore { base: false, .. } => return Err((400, "Expected base: true".into())),
            Resize::Set {
                width,
                height,
                scale,
                fit,
                ..
            } => {
                if let Some(id) = &fit {
                    if !(8..=64).contains(&id.len())
                        || !id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    {
                        return Err((400, "Invalid fit device id".into()));
                    }
                }
                let target = Desktop::new(width, height, scale.unwrap_or(inner.state.scale))
                    .validate()
                    .map_err(|e| (400, e))?;
                (target, fit.is_none(), fit)
            }
        };
        let (reply, rx) = oneshot::channel();
        inner.state.pending = Some(target);
        inner.state.last_error = None;
        inner.queued = Some(ResizeRequest {
            target,
            persist,
            fit,
            reply,
        });
        Ok(rx)
    }

    pub fn take_request(&self) -> Option<ResizeRequest> {
        let mut inner = self.0.lock().unwrap();
        let request = inner.queued.take()?;
        if request.reply.is_closed() {
            inner.state.pending = None;
            return None;
        }
        Some(request)
    }

    /// Called after backend, encoder and persistent settings have all succeeded.
    pub fn complete(&self, request: ResizeRequest, result: Result<(), String>, encoded: Size) {
        let mut inner = self.0.lock().unwrap();
        inner.state.pending = None;
        if result.is_ok() {
            if request.persist {
                inner.state.base = request.target;
            }
            inner.state.fit = request.fit;
            // Metadata is broadcast too, but existing pointer coordinates remain valid.
            inner.state.encoded = encoded;
            if inner.state.desktop != request.target.size
                || inner.state.scale != request.target.scale
            {
                inner.state.desktop = request.target.size;
                inner.state.scale = request.target.scale;
                inner.state.revision += 1;
            }
        }
        inner.state.last_error = result.as_ref().err().cloned();
        let _ = request.reply.send(result.map(|_| inner.state.clone()));
    }

    pub fn set_encoded(&self, size: Size) -> bool {
        let mut inner = self.0.lock().unwrap();
        let changed = inner.state.encoded != size;
        inner.state.encoded = size;
        changed
    }
}

/// Locked config > locked environment settings > saved selection > display config.
pub fn initial_desktop(
    config: &crate::config::Config,
    ui: &crate::config::ui::UiConfig,
) -> Result<(Desktop, bool), String> {
    resolve_desktop(config, ui, crate::console_config::load().display)
}

fn resolve_desktop(
    config: &crate::config::Config,
    ui: &crate::config::ui::UiConfig,
    saved: Option<Desktop>,
) -> Result<(Desktop, bool), String> {
    let locked = ui.screen.manual_resolution.locked && ui.screen.manual_resolution.value;
    let configured = Desktop::new(
        config.display.width,
        config.display.height,
        config.display.scale,
    );
    if config.display.locked {
        return Ok((configured.validate()?, true));
    }
    if locked {
        return Ok((
            Desktop::new(
                ui.screen.width.value,
                ui.screen.height.value,
                config.display.scale,
            )
            .validate()?,
            true,
        ));
    }
    if let Some(saved) = saved {
        match saved.validate() {
            Ok(size) => return Ok((size, false)),
            Err(err) => log::warn!("Ignoring invalid saved desktop size: {err}"),
        }
    }
    Ok((configured.validate()?, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_precedence_and_invalid_saved_values() {
        let mut config = crate::config::Config::default();
        config.display.scale = 1.5;
        let mut ui = crate::config::ui::UiConfig::from_env(&config);
        ui.screen.manual_resolution.locked = false;
        assert_eq!(
            resolve_desktop(&config, &ui, Some(Desktop::new(800, 600, 2.0))).unwrap(),
            (Desktop::new(800, 600, 2.0), false)
        );
        assert_eq!(
            resolve_desktop(&config, &ui, Some(Desktop::new(8000, 6000, 1.0))).unwrap(),
            (Desktop::new(1920, 1080, 1.5), false)
        );
        ui.screen.manual_resolution.value = true;
        ui.screen.manual_resolution.locked = true;
        ui.screen.width.value = 1280;
        ui.screen.height.value = 720;
        assert_eq!(
            resolve_desktop(&config, &ui, Some(Desktop::new(800, 600, 2.0))).unwrap(),
            (Desktop::new(1280, 720, 1.5), true)
        );
        config.display.locked = true;
        assert_eq!(
            resolve_desktop(&config, &ui, Some(Desktop::new(800, 600, 2.0))).unwrap(),
            (Desktop::new(1920, 1080, 1.5), true)
        );
    }
    #[test]
    fn scale_bounds_rounding_and_logical_minimum() {
        for scale in [f64::NAN, f64::INFINITY, 0.999, 3.001] {
            assert!(Desktop::new(1920, 1080, scale).validate().is_err());
        }
        assert!(Desktop::new(960, 600, 3.0).validate().is_ok());
        assert!(Desktop::new(958, 600, 3.0).validate().is_err());
        assert!(Desktop::new(960, 598, 3.0).validate().is_err());
        assert!(Desktop::new(480, 300, 1.504).validate().is_ok());
        assert!(Desktop::new(480, 300, 1.505).validate().is_err());
        assert_eq!(
            Desktop::new(1080, 2000, 2.756).validate().unwrap().scale,
            331.0 / 120.0
        );
    }

    #[test]
    fn scale_alone_advances_revision_and_legacy_resize_preserves_it() {
        let c = DisplayController::new(Desktop::new(1920, 1080, 1.0), false);
        for (scale, revision) in [(2.001, 1), (2.0, 2)] {
            let mut rx = c
                .request(Resize::Set {
                    fit: None,
                    width: 1920,
                    height: 1080,
                    scale: Some(scale),
                    revision,
                })
                .unwrap();
            c.complete(c.take_request().unwrap(), Ok(()), Size::new(960, 540));
            let s = rx.try_recv().unwrap().unwrap();
            assert_eq!(
                (s.revision, s.scale, s.encoded),
                (2, 2.0, Size::new(960, 540))
            );
        }
        let old = serde_json::from_str(r#"{"width":1280,"height":720,"revision":2}"#).unwrap();
        let mut rx = c.request(old).unwrap();
        c.complete(c.take_request().unwrap(), Ok(()), Size::new(1280, 720));
        let s = rx.try_recv().unwrap().unwrap();
        assert_eq!((s.revision, s.scale), (3, 2.0));
        assert_eq!(
            c.request(Resize::Set {
                fit: None,
                width: 320,
                height: 200,
                revision: 3,
                scale: None
            })
            .unwrap_err()
            .0,
            400
        );
    }

    #[test]
    fn fit_restore_and_save_are_transactional_even_at_the_same_size() {
        let base = Desktop::new(1920, 1080, 1.5);
        let phone = Desktop::new(780, 1448, 2.0);
        let c = DisplayController::new(base, false);
        let fit = |revision| Resize::Set {
            width: phone.size.width,
            height: phone.size.height,
            scale: Some(phone.scale),
            fit: Some("phone_01".into()),
            revision,
        };
        let restore = || serde_json::from_str(r#"{"base":true,"revision":2}"#).unwrap();
        let save = || serde_json::from_str(r#"{"width":780,"height":1448,"revision":2}"#).unwrap();
        let finish = |change, persist, result: Result<(), String>| {
            let mut reply = c.request(change).unwrap();
            let request = c.take_request().unwrap();
            assert_eq!(request.persist, persist);
            assert_eq!(c.snapshot().pending, Some(request.target));
            let size = request.target.size;
            c.complete(request, result, size);
            reply.try_recv().unwrap()
        };

        assert_eq!(
            DisplayController::new(base, true)
                .request(fit(1))
                .unwrap_err()
                .0,
            423
        );
        assert!(finish(fit(1), false, Err("pipeline".into())).is_err());
        assert_eq!((c.snapshot().fit, c.snapshot().base), (None, base));
        let fitted = finish(fit(1), false, Ok(())).unwrap();
        assert_eq!(fitted.fit.as_deref(), Some("phone_01"));
        assert_eq!(
            (fitted.desktop, fitted.scale, fitted.base),
            (phone.size, phone.scale, base)
        );
        assert_eq!(c.request(fit(1)).unwrap_err().0, 409);
        assert!(finish(restore(), false, Err("allocation".into())).is_err());
        assert!(finish(save(), true, Err("write".into())).is_err());
        assert_eq!(c.snapshot().fit, fitted.fit);
        assert_eq!(c.snapshot().base, base);
        assert_eq!(c.snapshot().revision, 2);

        let restored = finish(restore(), false, Ok(())).unwrap();
        assert_eq!(
            (restored.desktop, restored.scale, restored.fit),
            (base.size, base.scale, None)
        );
        assert_eq!(restored.base, base);
        assert_eq!(restored.revision, 3);
        finish(fit(3), false, Ok(())).unwrap();
        let saved = finish(
            Resize::Set {
                width: 780,
                height: 1448,
                scale: None,
                fit: None,
                revision: 4,
            },
            true,
            Ok(()),
        )
        .unwrap();
        assert_eq!((saved.revision, saved.base, saved.fit), (4, phone, None));
        let same = finish(fit(4), false, Ok(())).unwrap();
        assert_eq!(same.fit.as_deref(), Some("phone_01"));
        assert_eq!(same.revision, 4);
        assert_eq!(same.runtime, fitted.runtime);
        let restarted = DisplayController::new(saved.base, false).snapshot();
        assert_eq!((restarted.desktop, restarted.fit), (phone.size, None));
        assert_ne!(restarted.runtime, same.runtime);
    }

    #[test]
    fn temporary_requests_require_an_unambiguous_action_and_valid_device_id() {
        let c = DisplayController::new(Desktop::new(800, 600, 1.0), false);
        for id in [
            "",
            "1234567",
            "a.bcd0123",
            "abcd efgh",
            "无效字符",
            &"A".repeat(65),
        ] {
            let change = serde_json::from_value(serde_json::json!({
                "width":800,"height":600,"fit":id,"revision":1
            }))
            .unwrap();
            assert_eq!(c.request(change).unwrap_err().0, 400);
        }
        for body in [
            r#"{"width":800,"height":600,"fit":null,"revision":1}"#,
            r#"{"width":800,"height":600,"base":true,"revision":1}"#,
            r#"{"fit":"a-B_cDEF","base":true,"revision":1}"#,
        ] {
            assert!(serde_json::from_str::<Resize>(body).is_err());
        }
        let id = "a-B_cD09".repeat(8);
        let change = serde_json::from_value(serde_json::json!({
            "width":800,"height":600,"fit":id,"revision":1
        }))
        .unwrap();
        let _reply = c.request(change).unwrap();
        assert_eq!(
            c.request(Resize::Restore {
                base: true,
                revision: 1
            })
            .unwrap_err()
            .0,
            409
        );
        assert_eq!(c.take_request().unwrap().fit.as_deref(), Some(id.as_str()));
    }

    #[test]
    fn resource_bounds() {
        assert!(Size::new(3840, 2160).validate().is_ok());
        for (w, h) in [(0, 600), (800, 0), (801, 600), (7680, 4320), (8000, 200)] {
            assert!(Size::new(w, h).validate().is_err());
        }
    }
    #[test]
    fn changes_are_transactional_and_revisioned() {
        let c = DisplayController::new(Desktop::new(1920, 1080, 1.5), false);
        let mut rx = c
            .request(Resize::Set {
                fit: None,
                width: 1280,
                height: 720,
                scale: Some(2.0),
                revision: 1,
            })
            .unwrap();
        assert!(c
            .request(Resize::Set {
                fit: None,
                width: 800,
                height: 600,
                scale: None,
                revision: 1
            })
            .is_err());
        assert_eq!(c.snapshot().desktop, Size::new(1920, 1080));
        let pending = serde_json::to_value(c.snapshot()).unwrap();
        assert_eq!(pending["scale"], 1.5);
        assert_eq!(
            pending["pending"],
            serde_json::json!({"width":1280,"height":720,"scale":2.0})
        );
        let r = c.take_request().unwrap();
        c.complete(r, Err("allocation failed".into()), Size::new(1280, 720));
        assert!(rx.try_recv().unwrap().is_err());
        assert_eq!(c.snapshot().revision, 1);
        assert_eq!(c.snapshot().scale, 1.5);
        assert_eq!(c.snapshot().desktop, Size::new(1920, 1080));
        let snapshot = serde_json::to_value(c.snapshot()).unwrap();
        assert_eq!(snapshot["last_error"], "allocation failed");
        assert!(snapshot.get("error").is_none());
        let mut rx = c
            .request(Resize::Set {
                fit: None,
                width: 1280,
                height: 720,
                scale: Some(2.0),
                revision: 1,
            })
            .unwrap();
        let r = c.take_request().unwrap();
        c.complete(r, Ok(()), Size::new(1280, 720));
        assert_eq!(rx.try_recv().unwrap().unwrap().revision, 2);
        assert!(c.snapshot().last_error.is_none());
        assert!(c
            .request(Resize::Set {
                fit: None,
                width: 800,
                height: 600,
                scale: None,
                revision: 1
            })
            .is_err());
        c.set_encoded(Size::new(640, 360));
        assert_eq!(c.snapshot().desktop, Size::new(1280, 720));
        assert_eq!(c.snapshot().revision, 2);
        assert_eq!(c.snapshot().scale, 2.0);
    }
    #[test]
    fn locked_and_cancelled_requests() {
        let c = DisplayController::new(Desktop::new(800, 600, 1.0), true);
        assert_eq!(
            c.request(Resize::Set {
                fit: None,
                width: 1280,
                height: 720,
                scale: None,
                revision: 1
            })
            .unwrap_err()
            .0,
            423
        );
        let c = DisplayController::new(Desktop::new(800, 600, 2.0), false);
        drop(
            c.request(Resize::Set {
                fit: None,
                width: 1280,
                height: 720,
                scale: Some(2.0),
                revision: 1,
            })
            .unwrap(),
        );
        assert!(c.take_request().is_none());
        assert!(c.snapshot().pending.is_none());
    }
}
