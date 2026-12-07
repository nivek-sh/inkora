//! Domain types shared by every Inkora crate.
//!
//! Everything that points into a recording (notes, transcript segments,
//! frames, guide steps, chat citations) does so through [`MediaTime`], the
//! position in the media file. That single key keeps a session linked
//! together when results are regenerated with another model.

mod analysis;
mod brief;
mod job;
mod media;
mod note;
mod recording_clock;
mod session;
mod time;
mod transcript;

pub use analysis::{
    Block, BriefPlan, Chapter, Document, Frame, Guide, GuideStep, Moment, MomentKind, OutputKind,
    PlannedOutput, Rect, SessionMap, Summary, SummarySection, TimeMarks, TimedText, VisualFinding,
    markdown_table,
};
pub use brief::{Brief, BriefId, normalize_brief_text};
pub use job::{Job, JobStage, JobStatus, TranscribeOptions};
pub use media::{MediaInfo, MediaTrack, TrackKind};
pub use note::{Note, NoteId, NoteKind, NoteOrigin, insert_sorted};
pub use recording_clock::RecordingClock;
pub use session::{MediaRef, Session, SessionId, SessionSource, Timestamp};
pub use time::{MediaTime, ParseMediaTimeError};
pub use transcript::{TranscriptSegment, Word, segment_at};
