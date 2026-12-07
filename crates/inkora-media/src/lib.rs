//! Media handling for Inkora: probing files with ffprobe, extracting audio,
//! fingerprinting referenced files and playing them with libmpv.
//!
//! Native tools are found at runtime (see [`locate`]); a missing ffprobe or
//! libmpv is reported as an error, never a crash.

pub mod audio;
pub mod fingerprint;
pub mod frames;
pub mod locate;
pub mod mpv;
pub mod player;
pub mod probe;
pub mod process;

pub use fingerprint::{FileFingerprint, fingerprint};
pub use player::{Player, PlayerEvent, PlayerState};
pub use probe::{ProbeError, probe};
