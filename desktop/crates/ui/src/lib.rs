//! Vues GPUI de WaifuChat. Aucune logique réseau : une vue reçoit son état, elle ne va pas le chercher.

pub mod demo;
pub mod frame;
pub mod emoji_picker;
pub mod grouping;
pub mod login;
pub mod main_view;
mod markup;
pub mod modal;
pub mod settings;
pub mod room_dialog;
pub mod profile;
pub mod shortcuts;
pub mod theme;
pub mod thread_panel;
pub mod theme_gpui;
pub mod timeline_proto;

pub use frame::WindowFrame;
pub use emoji_picker::{EmojiPicker, EmojiPickerEvent};
pub use login::{initial_homeserver, LoginEvent, LoginView, DEFAULT_HOMESERVER};
pub use main_view::{
    classify_pick, Handoff, KeyHandoff, MainEvent, MainView, PickResult, RoomsState, EVENT_ROW_HEIGHT,
    PICKER_UNAVAILABLE,
};
pub use modal::ModalState;
pub use profile::{ProfileEvent, ProfileView};
pub use theme::{AccentChoice, ThemeMode, WaifuTheme};
pub use thread_panel::{ThreadCommand, ThreadPanel, ThreadPanelEvent};
pub use theme_gpui::{install as install_theme, Palette};
pub use timeline_proto::{generate_messages, summarize, BenchReport, ProtoBody, ProtoMessage, TimelineBench, TimelineProto, PROTO_MESSAGES};
