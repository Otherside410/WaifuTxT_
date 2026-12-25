//! Types purs du domaine WaifuChat : aucune I/O ; seule dépendance, l'analyseur Markdown (`markdown`, pur lui aussi).

use std::fmt;

mod connection;
mod desktop;
mod emoji;
mod event;
mod highlight;
mod keys;
mod markup;
mod media;
mod members;
mod pins;
mod profile;
mod recovery;
mod room;
mod session;
mod settings;
mod text;
mod threads;
mod verification;

pub use connection::ConnectionState;
pub use desktop::{escape_notification_markup, notification_body, should_notify, DesktopSettings, IncomingMessage};
pub use emoji::{
    emoji_query, emojis, replace_shortcodes, same_emoji, search_emojis, Emoji, EMOJI_GROUPS, MAX_EMOJI_SUGGESTIONS,
};
pub use event::{
    apply_edit, last_read_marker, Presence, merge_events, prepare_message, read_by_label, redact_event,
    typing_label, Applied, EventState, EventVm, FailedAction, MergeOutcome, SendFailure,
    remember_recent_emoji, ReactionVm, ReplyVm, TimelineState, TimelineStatus, TimelineUpdate, TypingThrottle,
    MAX_RECENT_EMOJIS, QUICK_EMOJIS, REDACTED_PLACEHOLDER,
    TYPING_IDLE_MS, TYPING_RESEND_MS, UNDECRYPTABLE_PLACEHOLDER,
};
pub use highlight::{highlight, Token};
pub use keys::{
    validate_key_file, KeyFileAction, KeyFileReport, KeyFileRequest, Passphrase, KEY_FILE_NAME, MIN_PASSPHRASE_CHARS,
};
pub use markup::{
    formatted_message, is_mention_link, list_marker, markdown_blocks, mention_spans, message_blocks, needs_full_view, preview, preview_is_cut, trim_blocks, Block, Span, Style, MAX_NESTING,
};
pub use media::{
    avatar_key,
    fit_within, format_size, media_display, sniff_image_format, too_large_message, ImageKind,
    MediaDisplay, MediaKind, MediaLoad, MediaPayload, MediaStatus, MediaVm, MAX_INLINE_IMAGE_BYTES,
    MAX_UPLOAD_BYTES, MEDIA_UNAVAILABLE, THUMBNAIL_SIDE, TOO_LARGE_PREFIX,
};
pub use members::{
    member_name, member_rows, mention_text, MemberCardVm, MemberRole, MemberRow, MembersStatus, MembersUpdate, RoomMemberVm,
};
pub use pins::{edit_pins, pin_action, pins_label, PinCommand, PinnedContent, PinnedVm, PinsUpdate};
pub use profile::{
    check_profile_image, validate_name, validate_profile_text, AccountPassword, AvatarDraft, Crop, DeviceVm, ImageBytes, ProfileCommand,
    ProfileSection, ProfileUpdate, ProfileVm, MAX_AVATAR_BYTES, MAX_BANNER_BYTES, MAX_BIO_CHARS, MAX_DEVICE_NAME_CHARS,
    MAX_DISPLAY_NAME_CHARS, MAX_STATUS_CHARS, PRESENCE_CHOICES,
};
pub use recovery::{validate_recovery_key, KeyStatus, RecoveryKey};
pub use room::{
    initials, sections, sort_rooms, space_badge, top_spaces, unread_rooms, validate_contact, validate_room_name, Badge, InviteVm,
    RoomCommand, RoomKind, RoomOutcome, RoomVm, Section, SectionTitle,
};
pub use session::{validate_login, LoginField, LoginRequest, Session, ValidationError};
pub use settings::{Settings, ThemeMode, TypingStyle, WaifuId, DEFAULT_ACCENT};
pub use text::{
    auto_capital, find_links, find_mentions, localpart, mention_insertion, mention_query, mention_suggestions, quote_preview,
    rich_text, web_url, MemberVm, Mention, RichText, SpanKind, MAX_MENTION_SUGGESTIONS,
};

pub use threads::{replies_label, sort_threads, split_thread, ThreadBadge, ThreadVm, ThreadsUpdate};

pub use verification::{
    validate_user_id, SasEmoji, VerificationCommand, VerificationPeer, VerificationStage, VerificationUpdate, VerificationVm,
};

macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            /// Identifiant sous sa forme textuelle Matrix.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }
    };
}

string_id! {
    /// Identifiant de salon Matrix (`!abc:server`).
    RoomId
}
string_id! {
    /// Identifiant d'événement Matrix (`$abc`).
    EventId
}
string_id! {
    /// Identifiant d'utilisateur Matrix (`@alice:server`).
    UserId
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_returns_original_string() {
        assert_eq!(RoomId::from("!r:example.org").to_string(), "!r:example.org");
        assert_eq!(EventId::from("$e").to_string(), "$e");
        assert_eq!(UserId::from("@u:example.org").as_str(), "@u:example.org");
    }

    #[test]
    fn ids_compare_by_value() {
        assert_eq!(UserId::from("@a:b"), UserId::from("@a:b"));
        assert_ne!(UserId::from("@a:b"), UserId::from("@c:b"));
    }
}
