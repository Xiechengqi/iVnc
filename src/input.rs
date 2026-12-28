//! Input event types for WebRTC input forwarding
//!
//! Defines the input event data structures used by the data channel
//! and compositor input injection.

pub mod human;
pub mod keysym;
pub mod repeat;
pub mod scroll;
pub mod text_commit;

/// Input event types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    MouseMove,
    MouseButton,
    MouseWheel,
    Keyboard,
    KeyboardRepeat { expires: std::time::Instant },
    KeyboardReset,
    TextInput,
    Clipboard,
    ClipboardBinary,
    PasteStart,
    Paste,
    Ping,
    WindowFocus,
    WindowFocusStable,
    WindowClose,
}

/// Input event data passed from WebRTC data channel to compositor
#[derive(Debug, Clone)]
pub struct InputEventData {
    pub event_type: InputEvent,
    pub geometry_revision: Option<u64>,
    pub mouse_x: i32,
    pub mouse_y: i32,
    pub mouse_button: u8,
    pub button_pressed: bool,
    pub wheel_delta_x: i16,
    pub wheel_delta_y: i16,
    pub scroll: Option<scroll::ScrollDelta>,
    pub keysym: u32,
    pub key_pressed: bool,
    /// Set only on a control channel that supplies its own key repeats.
    pub key_source: Option<uuid::Uuid>,
    pub button_mask: u32,
    pub text: String,
    pub mime_type: String,
    pub timestamp: u64,
    pub window_id: u32,
    pub window_key: Option<uuid::Uuid>,
    pub paste: Option<crate::clipboard::paste::PasteCommand>,
    pub text_commit: Option<text_commit::TextCommit>,
    pub human_takeover: bool,
}

impl Default for InputEventData {
    fn default() -> Self {
        Self {
            event_type: InputEvent::MouseMove,
            geometry_revision: None,
            mouse_x: 0,
            mouse_y: 0,
            mouse_button: 0,
            button_pressed: false,
            wheel_delta_x: 0,
            wheel_delta_y: 0,
            scroll: None,
            keysym: 0,
            key_pressed: false,
            key_source: None,
            button_mask: 0,
            text: String::new(),
            mime_type: String::new(),
            timestamp: 0,
            window_id: 0,
            window_key: None,
            paste: None,
            text_commit: None,
            human_takeover: false,
        }
    }
}
