//! Domain types shared by every Inkora crate.
//!
//! Everything that points into a recording (notes, transcript segments,
//! frames, guide steps, chat citations) does so through [`MediaTime`], the
//! position in the media file. That single key keeps a session linked
//! together when results are regenerated with another model.

mod note;
mod recording_clock;
mod session;
mod time;

pub use note::{Note, NoteId, NoteKind, NoteOrigin, insert_sorted};
pub use recording_clock::RecordingClock;
pub use session::{Session, SessionId, SessionSource};
pub use time::{MediaTime, ParseMediaTimeError};
