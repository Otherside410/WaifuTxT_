//! Seule crate qui parle à `matrix-sdk` (client, sync, salons, timeline, envoi, médias).
//!
//! Étape 2 : client, connexion, restauration, déconnexion. Étape 3 : synchronisation, salons, clés de récupération. Dépend de `domain`.

pub mod client;
pub mod error;
mod html;
pub mod key_files;
pub mod media;
pub mod members;
pub mod pins;
pub mod profile;
pub mod recovery;
pub mod room_commands;
pub mod rooms;
pub mod sync;
pub mod threads;
pub mod timeline;
pub mod verification;

#[cfg(test)]
mod test_support;

pub use client::{
    build_client, erase_session, forget_session, login, logout, open_stored_client, purge_local_session, remember_homeserver, restore, resume, revoke,
    sign_in, sign_in_volatile, stored_homeserver,
};
pub use matrix_sdk::Client;
pub use error::{MatrixError, Result};
pub use key_files::run_key_file;
pub use media::{MediaCache, MediaError};
pub use members::{member_card, open_direct, run_members};
pub use pins::run_pins;
pub use profile::run_profile;
pub use recovery::{key_status, recover};
pub use room_commands::run_room_command;
pub use rooms::room_list;
pub use sync::{local_snapshot, presence_updates, run_sync, SyncUpdate};
pub use threads::{run_threads, ThreadsCommand};
pub use timeline::{run_thread, run_timeline, TimelineCommand, PAGE_SIZE};
pub use verification::run_verifications;
