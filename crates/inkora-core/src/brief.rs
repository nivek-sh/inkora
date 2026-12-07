use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::Timestamp;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BriefId(pub Uuid);

impl BriefId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for BriefId {
    fn default() -> Self {
        Self::new()
    }
}

/// Session instructions: free text the user gives the AI about what the
/// recording contains and what output they expect.
///
/// Every edit is a new version so results stay traceable to the exact text
/// that produced them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    pub id: BriefId,
    pub version: u32,
    pub text: String,
    pub created_at: Timestamp,
}

/// Trims the text and maps blank input to `None`, so "no instructions" has a
/// single representation.
pub fn normalize_brief_text(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_briefs_are_none() {
        assert_eq!(normalize_brief_text("  \n\t"), None);
        assert_eq!(normalize_brief_text("  hola \n").as_deref(), Some("hola"));
    }
}
