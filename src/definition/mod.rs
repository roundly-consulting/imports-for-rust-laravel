//! What an importer declares: its fields, keys, ownership, target and limits.

pub(crate) mod field;
pub(crate) mod importer;
mod keys;
mod limits;
pub(crate) mod ownership;
pub(crate) mod rules;
pub(crate) mod target;
pub(crate) mod value;

pub use field::{Field, Normalizer};
pub use importer::{
    ChangeDetection, FieldChange, FileDuplicateCheck, FileDuplicates, FileImporter, FileRules, Importer, RecordWrite,
};
pub use keys::{FileKey, NaturalKey};
pub use limits::Limits;
pub use ownership::{OwnerCondition, Ownership};
pub use rules::{CustomCheck, Rule};
pub use target::{ImportTarget, Record};
pub use value::{FieldValue, Label};
#[cfg(test)]
mod tests;
