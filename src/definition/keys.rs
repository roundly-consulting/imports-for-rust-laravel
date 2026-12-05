//! What makes a row match an existing record ([`NaturalKey`]) or repeat an earlier row of the same
//! file ([`FileKey`]).

/// How a row finds the existing record it duplicates: an ordered list of candidates, each one or
/// more fields compared with the same-named columns (a reference with `store_as()` by the
/// referenced record's key). `NaturalKey::by(["email"]).then(["phone"]).case_insensitive()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NaturalKey {
    /// The candidates, tried in order.
    pub candidates: Vec<Vec<String>>,
    /// Whether text parts compare lower-cased.
    pub case_insensitive: bool,
}

impl NaturalKey {
    /// A key of one or more fields.
    pub fn by<I, S>(fields: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            candidates: vec![fields.into_iter().map(Into::into).collect()],
            case_insensitive: false,
        }
    }

    /// A further candidate, tried when the earlier ones match nothing.
    #[must_use]
    pub fn then<I, S>(mut self, fields: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.candidates.push(fields.into_iter().map(Into::into).collect());
        self
    }

    /// Compare text parts lower-cased.
    #[must_use]
    pub const fn case_insensitive(mut self) -> Self {
        self.case_insensitive = true;
        self
    }

    /// Every field the candidates name, once, in order.
    #[must_use]
    pub fn fields(&self) -> Vec<String> {
        unique(&self.candidates)
    }
}

/// What makes a row unique within one file, without matching existing records:
/// `FileKey::by(["email"]).case_insensitive()`. A later row that shares any filled candidate with
/// an earlier one is a duplicate within the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileKey {
    /// The candidates.
    pub candidates: Vec<Vec<String>>,
    /// Whether text parts compare lower-cased.
    pub case_insensitive: bool,
}

impl FileKey {
    /// A key of one or more fields.
    pub fn by<I, S>(fields: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            candidates: vec![fields.into_iter().map(Into::into).collect()],
            case_insensitive: false,
        }
    }

    /// A further candidate.
    #[must_use]
    pub fn then<I, S>(mut self, fields: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.candidates.push(fields.into_iter().map(Into::into).collect());
        self
    }

    /// Compare text parts lower-cased.
    #[must_use]
    pub const fn case_insensitive(mut self) -> Self {
        self.case_insensitive = true;
        self
    }

    /// Every field the candidates name, once, in order.
    #[must_use]
    pub fn fields(&self) -> Vec<String> {
        unique(&self.candidates)
    }
}

fn unique(candidates: &[Vec<String>]) -> Vec<String> {
    let mut fields: Vec<String> = Vec::new();
    for field in candidates.iter().flatten() {
        if !fields.contains(field) {
            fields.push(field.clone());
        }
    }
    fields
}
