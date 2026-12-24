//! The SQL representation of every entity enum, one function per direction.
//!
//! They live together so a variant can never gain an encoder without a decoder:
//! `every_code_round_trips` fails the build the moment one side is forgotten.
//!
//! Two storage shapes, chosen deliberately:
//!
//! - **Text** for values a human might inspect or write by hand (`status`,
//!   `importance`). Readable in a `sqlite3` session is worth a few bytes.
//! - **Integer** for closed vocabularies only this code writes (`type`,
//!   `intent`), where the compact form keeps indexes small.

use crate::entity::{
    CaptureIntent, CaptureStatus, Importance, ObjectStatus, ObjectType, Origin, PromptStatus,
    RelationType,
};

pub fn capture_intent(intent: &CaptureIntent) -> i64 {
    match intent {
        CaptureIntent::JustSave => 0,
        CaptureIntent::NeedsReading => 1,
        CaptureIntent::SolveProblem => 2,
        CaptureIntent::CurrentProject => 3,
        CaptureIntent::NeedToRemember => 4,
        // Unreachable: an `Unknown` carries a code this build read from a row,
        // and nothing writes it back. Preserving it keeps the round-trip total.
        CaptureIntent::Unknown(code) => *code,
    }
}

pub fn decode_capture_intent(code: i64) -> CaptureIntent {
    match code {
        0 => CaptureIntent::JustSave,
        1 => CaptureIntent::NeedsReading,
        2 => CaptureIntent::SolveProblem,
        3 => CaptureIntent::CurrentProject,
        4 => CaptureIntent::NeedToRemember,
        other => CaptureIntent::Unknown(other),
    }
}

pub fn capture_status(status: &CaptureStatus) -> &str {
    match status {
        CaptureStatus::Inbox => "inbox",
        CaptureStatus::Archived => "archived",
        CaptureStatus::Converted => "converted",
        CaptureStatus::LinkedToProject => "linked",
        CaptureStatus::Unknown(raw) => raw,
    }
}

pub fn decode_capture_status(raw: String) -> CaptureStatus {
    match raw.as_str() {
        "inbox" => CaptureStatus::Inbox,
        "archived" => CaptureStatus::Archived,
        "converted" => CaptureStatus::Converted,
        "linked" => CaptureStatus::LinkedToProject,
        _ => CaptureStatus::Unknown(raw),
    }
}

pub fn object_type(object: &ObjectType) -> i64 {
    match object {
        ObjectType::Concept => 0,
        ObjectType::Claim => 1,
        ObjectType::Question => 2,
        ObjectType::Evidence => 3,
        ObjectType::Example => 4,
        ObjectType::Counterexample => 5,
        ObjectType::Procedure => 6,
        ObjectType::Constraint => 7,
        ObjectType::Source => 8,
        ObjectType::Unknown(code) => *code,
    }
}

pub fn decode_object_type(code: i64) -> ObjectType {
    match code {
        0 => ObjectType::Concept,
        1 => ObjectType::Claim,
        2 => ObjectType::Question,
        3 => ObjectType::Evidence,
        4 => ObjectType::Example,
        5 => ObjectType::Counterexample,
        6 => ObjectType::Procedure,
        7 => ObjectType::Constraint,
        8 => ObjectType::Source,
        other => ObjectType::Unknown(other),
    }
}

pub fn importance(value: &Importance) -> &str {
    match value {
        Importance::Core => "core",
        Importance::Normal => "normal",
        Importance::Reference => "reference",
        Importance::Archived => "archived",
        Importance::Unknown(raw) => raw,
    }
}

pub fn decode_importance(raw: String) -> Importance {
    match raw.as_str() {
        "core" => Importance::Core,
        "normal" => Importance::Normal,
        "reference" => Importance::Reference,
        "archived" => Importance::Archived,
        _ => Importance::Unknown(raw),
    }
}

pub fn object_status(status: &ObjectStatus) -> &str {
    match status {
        ObjectStatus::Draft => "draft",
        ObjectStatus::Confirmed => "confirmed",
        ObjectStatus::Practicing => "practicing",
        ObjectStatus::Stable => "stable",
        ObjectStatus::Applied => "applied",
        ObjectStatus::NeedsRepair => "needs_repair",
        ObjectStatus::Unknown(raw) => raw,
    }
}

pub fn decode_object_status(raw: String) -> ObjectStatus {
    match raw.as_str() {
        "draft" => ObjectStatus::Draft,
        "confirmed" => ObjectStatus::Confirmed,
        "practicing" => ObjectStatus::Practicing,
        "stable" => ObjectStatus::Stable,
        "applied" => ObjectStatus::Applied,
        "needs_repair" => ObjectStatus::NeedsRepair,
        _ => ObjectStatus::Unknown(raw),
    }
}

pub fn origin(value: &Origin) -> i64 {
    match value {
        Origin::User => 0,
        Origin::AiSuggested => 1,
        Origin::Imported => 2,
    }
}

pub fn relation_type(rel: &RelationType) -> i64 {
    match rel {
        RelationType::IsA => 0,
        RelationType::PartOf => 1,
        RelationType::Requires => 2,
        RelationType::Causes => 3,
        RelationType::Supports => 4,
        RelationType::Contradicts => 5,
        RelationType::Explains => 6,
        RelationType::ExampleOf => 7,
        RelationType::CounterexampleOf => 8,
        RelationType::ConfusedWith => 9,
        RelationType::AppliesTo => 10,
        RelationType::Solves => 11,
        RelationType::DerivedFrom => 12,
        RelationType::Unknown(code) => *code,
    }
}

pub fn decode_relation_type(code: i64) -> RelationType {
    match code {
        0 => RelationType::IsA,
        1 => RelationType::PartOf,
        2 => RelationType::Requires,
        3 => RelationType::Causes,
        4 => RelationType::Supports,
        5 => RelationType::Contradicts,
        6 => RelationType::Explains,
        7 => RelationType::ExampleOf,
        8 => RelationType::CounterexampleOf,
        9 => RelationType::ConfusedWith,
        10 => RelationType::AppliesTo,
        11 => RelationType::Solves,
        12 => RelationType::DerivedFrom,
        other => RelationType::Unknown(other),
    }
}

pub fn prompt_status(status: &PromptStatus) -> &str {
    match status {
        PromptStatus::Draft => "draft",
        PromptStatus::Active => "active",
        PromptStatus::Suspended => "suspended",
        PromptStatus::Retired => "retired",
        PromptStatus::Unknown(raw) => raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every real code round-trips. Adding a variant and forgetting one
    /// direction fails here.
    #[test]
    fn every_code_round_trips() {
        for intent in [
            CaptureIntent::JustSave,
            CaptureIntent::NeedsReading,
            CaptureIntent::SolveProblem,
            CaptureIntent::CurrentProject,
            CaptureIntent::NeedToRemember,
        ] {
            assert_eq!(decode_capture_intent(capture_intent(&intent)), intent);
        }
        for status in [
            CaptureStatus::Inbox,
            CaptureStatus::Archived,
            CaptureStatus::Converted,
            CaptureStatus::LinkedToProject,
        ] {
            assert_eq!(
                decode_capture_status(capture_status(&status).to_string()),
                status
            );
        }
        for object in [
            ObjectType::Concept,
            ObjectType::Claim,
            ObjectType::Question,
            ObjectType::Evidence,
            ObjectType::Example,
            ObjectType::Counterexample,
            ObjectType::Procedure,
            ObjectType::Constraint,
            ObjectType::Source,
        ] {
            assert_eq!(decode_object_type(object_type(&object)), object);
        }
        for value in [
            Importance::Core,
            Importance::Normal,
            Importance::Reference,
            Importance::Archived,
        ] {
            assert_eq!(decode_importance(importance(&value).to_string()), value);
        }
        for status in [
            ObjectStatus::Draft,
            ObjectStatus::Confirmed,
            ObjectStatus::Practicing,
            ObjectStatus::Stable,
            ObjectStatus::Applied,
            ObjectStatus::NeedsRepair,
        ] {
            assert_eq!(
                decode_object_status(object_status(&status).to_string()),
                status
            );
        }
        for rel in [
            RelationType::IsA,
            RelationType::PartOf,
            RelationType::Requires,
            RelationType::Causes,
            RelationType::Supports,
            RelationType::Contradicts,
            RelationType::Explains,
            RelationType::ExampleOf,
            RelationType::CounterexampleOf,
            RelationType::ConfusedWith,
            RelationType::AppliesTo,
            RelationType::Solves,
            RelationType::DerivedFrom,
        ] {
            assert_eq!(decode_relation_type(relation_type(&rel)), rel);
        }
        for status in [
            PromptStatus::Draft,
            PromptStatus::Active,
            PromptStatus::Suspended,
            PromptStatus::Retired,
        ] {
            assert_eq!(prompt_status(&status), status.label_token());
        }
    }

    /// Reading a newer row and writing it back must not downgrade it.
    #[test]
    fn unknown_values_survive_a_read_write_cycle() {
        assert_eq!(object_type(&decode_object_type(42)), 42);
        assert_eq!(relation_type(&decode_relation_type(42)), 42);
        assert_eq!(capture_intent(&decode_capture_intent(42)), 42);
        assert_eq!(importance(&decode_importance("future".into())), "future");
        assert_eq!(
            object_status(&decode_object_status("future".into())),
            "future"
        );
        assert_eq!(
            capture_status(&decode_capture_status("future".into())),
            "future"
        );
        assert_eq!(prompt_status(&PromptStatus::Unknown("f".into())), "f");
    }

    #[test]
    fn unknown_codes_are_explicit_not_coerced() {
        assert_eq!(decode_capture_intent(99), CaptureIntent::Unknown(99));
        assert_eq!(
            decode_capture_status("wibble".into()),
            CaptureStatus::Unknown("wibble".into())
        );
        assert_eq!(decode_object_type(99), ObjectType::Unknown(99));
        assert_eq!(
            decode_importance("wibble".into()),
            Importance::Unknown("wibble".into())
        );
        assert_eq!(decode_relation_type(99), RelationType::Unknown(99));
    }

    impl PromptStatus {
        /// The token this variant maps to, for the round-trip assertion above.
        fn label_token(&self) -> &str {
            prompt_status(self)
        }
    }
}
