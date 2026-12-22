//! The entity vocabulary: identifiers, enums, and lifecycle states.
//!
//! This module is pure data — no SQL, no I/O. The mapping between these types
//! and their stored representation lives in [`crate::codes`], one place per
//! direction.
//!
//! Every enum that can be read back from the database carries an `Unknown`
//! variant holding the value this build did not recognise. It exists so that
//! opening a workspace written by a *newer* build degrades into "this build does
//! not understand that row" instead of silently reinterpreting it as some real
//! value. `Unknown` is lossless: the raw code or label travels with it, so a
//! read-modify-write cycle cannot downgrade the row.

use std::fmt;

/// Stable identifier for a knowledge object, relation, prompt, etc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId(pub u64);

impl ObjectId {
    pub const FIRST: ObjectId = ObjectId(1);

    #[inline]
    pub fn next(self) -> ObjectId {
        ObjectId(self.0.wrapping_add(1))
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "o{}", self.0)
    }
}

// ---------------------------------------------------------------------------
// Knowledge object / relation / prompt vocabulary
// ---------------------------------------------------------------------------

/// Knowledge-object types.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ObjectType {
    Concept,
    Claim,
    Question,
    Evidence,
    Example,
    Counterexample,
    Procedure,
    Constraint,
    Source,
    /// A code from a newer build. The raw code is preserved.
    Unknown(i64),
}

impl ObjectType {
    /// Short human label, lowercased, used in lists and relations.
    pub fn label(&self) -> &str {
        match self {
            ObjectType::Concept => "concept",
            ObjectType::Claim => "claim",
            ObjectType::Question => "question",
            ObjectType::Evidence => "evidence",
            ObjectType::Example => "example",
            ObjectType::Counterexample => "counterexample",
            ObjectType::Procedure => "procedure",
            ObjectType::Constraint => "constraint",
            ObjectType::Source => "source",
            ObjectType::Unknown(_) => "unknown",
        }
    }
}

/// Typed, directional relations.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RelationType {
    IsA,
    PartOf,
    Requires,
    Causes,
    Supports,
    Contradicts,
    Explains,
    ExampleOf,
    CounterexampleOf,
    ConfusedWith,
    AppliesTo,
    Solves,
    DerivedFrom,
    /// A code from a newer build. The raw code is preserved.
    Unknown(i64),
}

impl RelationType {
    /// Lowercased snake token used in serialisation.
    pub fn token(&self) -> &str {
        match self {
            RelationType::IsA => "is_a",
            RelationType::PartOf => "part_of",
            RelationType::Requires => "requires",
            RelationType::Causes => "causes",
            RelationType::Supports => "supports",
            RelationType::Contradicts => "contradicts",
            RelationType::Explains => "explains",
            RelationType::ExampleOf => "example_of",
            RelationType::CounterexampleOf => "counterexample_of",
            RelationType::ConfusedWith => "confused_with",
            RelationType::AppliesTo => "applies_to",
            RelationType::Solves => "solves",
            RelationType::DerivedFrom => "derived_from",
            RelationType::Unknown(_) => "unknown",
        }
    }

    /// Arrow label rendered between two nodes in the local relation view.
    pub fn label(&self) -> &str {
        match self {
            RelationType::IsA => "is a",
            RelationType::PartOf => "part of",
            RelationType::Requires => "requires",
            RelationType::Causes => "causes",
            RelationType::Supports => "supports",
            RelationType::Contradicts => "contradicts",
            RelationType::Explains => "explains",
            RelationType::ExampleOf => "example of",
            RelationType::CounterexampleOf => "counterexample of",
            RelationType::ConfusedWith => "confused with",
            RelationType::AppliesTo => "applies to",
            RelationType::Solves => "solves",
            RelationType::DerivedFrom => "derived from",
            RelationType::Unknown(_) => "unknown",
        }
    }

    /// Whether this relation should seed a discrimination/comparison task.
    pub fn seeds_comparison(&self) -> bool {
        matches!(self, RelationType::ConfusedWith | RelationType::Contradicts)
    }
}

/// Prompt types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PromptType {
    RecallFact,
    ExplainWhy,
    ReconstructSteps,
    Discriminate,
    ApplyCase,
    DesignTask,
    FreeReconstruction,
}

impl PromptType {
    pub fn label(self) -> &'static str {
        match self {
            PromptType::RecallFact => "Recall",
            PromptType::ExplainWhy => "Explain",
            PromptType::ReconstructSteps => "Reconstruct",
            PromptType::Discriminate => "Discriminate",
            PromptType::ApplyCase => "Apply",
            PromptType::DesignTask => "Design",
            PromptType::FreeReconstruction => "Reconstruct (free)",
        }
    }
}

// ---------------------------------------------------------------------------
// Importance & review ratings
// ---------------------------------------------------------------------------

/// Object importance tier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum Importance {
    Core,
    #[default]
    Normal,
    Reference,
    Archived,
    /// A label from a newer build. The raw label is preserved.
    Unknown(String),
}

impl Importance {
    pub fn is_scheduled(&self) -> bool {
        matches!(self, Importance::Core | Importance::Normal)
    }

    pub fn label(&self) -> &str {
        match self {
            Importance::Core => "core",
            Importance::Normal => "normal",
            Importance::Reference => "reference",
            Importance::Archived => "archived",
            Importance::Unknown(_) => "unknown",
        }
    }
}

/// FSRS-compatible scheduling rating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Rating {
    Again,
    Hard,
    Good,
    Easy,
}

/// Effort / retrieval-cost dimension recorded per review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Effort {
    Blank,   // could not recall at all
    Hard,    // recalled with strong effort
    Some,    // recalled with some effort
    Instant, // recalled immediately
}

// ---------------------------------------------------------------------------
// Status machines
// ---------------------------------------------------------------------------

/// Capture lifecycle.
///
/// Exactly one state is searchable (`Inbox`). The others record that the user or
/// the app has dealt with the fragment, which is why they leave the index: a
/// capture that keeps surfacing after being filed away is indistinguishable from
/// one that was never triaged.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum CaptureStatus {
    /// Fresh capture, not yet triaged.
    #[default]
    Inbox,
    /// Filed away: still listed, deliberately out of search.
    Archived,
    /// Promoted into a document, which is now the source of truth.
    Converted,
    LinkedToProject,
    /// A label from a newer build. The raw label is preserved.
    Unknown(String),
}

/// The "why did I capture this?" triage tag.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CaptureIntent {
    JustSave,
    NeedsReading,
    SolveProblem,
    CurrentProject,
    NeedToRemember,
    /// A code from a newer build. The raw code is preserved.
    Unknown(i64),
}

impl CaptureIntent {
    pub fn label(&self) -> &str {
        match self {
            CaptureIntent::JustSave => "just save",
            CaptureIntent::NeedsReading => "needs reading",
            CaptureIntent::SolveProblem => "solve a problem",
            CaptureIntent::CurrentProject => "current project",
            CaptureIntent::NeedToRemember => "need to remember",
            CaptureIntent::Unknown(_) => "unknown",
        }
    }
}

/// Knowledge-object lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum ObjectStatus {
    #[default]
    Draft,
    Confirmed,
    Practicing,
    Stable,
    Applied,
    NeedsRepair,
    /// A label from a newer build. The raw label is preserved.
    Unknown(String),
}

/// Prompt lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum PromptStatus {
    #[default]
    Draft,
    Active,
    Suspended,
    Retired,
    /// A label from a newer build. The raw label is preserved.
    Unknown(String),
}

/// Origin tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum Origin {
    #[default]
    User,
    AiSuggested,
    Imported,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_variants_are_distinguishable_from_every_real_one() {
        assert_ne!(ObjectType::Unknown(9), ObjectType::Concept);
        assert_ne!(Importance::Unknown("x".into()), Importance::Normal);
        assert_ne!(CaptureStatus::Unknown("x".into()), CaptureStatus::Inbox);
        assert_eq!(ObjectType::Unknown(9).label(), "unknown");
    }

    /// Copy is preserved exactly where a value is a plain small enum, so the
    /// ergonomics of the common path did not regress.
    #[test]
    fn simple_vocabulary_stays_copy() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<PromptType>();
        assert_copy::<Rating>();
        assert_copy::<Effort>();
        assert_copy::<Origin>();
        assert_copy::<ObjectId>();
    }
}
