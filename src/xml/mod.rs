//! A minimal, safe XML pull parser and writer for the XLSX parts (laravel-rust's tree holds no
//! XML crate).
//!
//! The reader never resolves an entity beyond the five predefined ones and character references:
//! any `<!DOCTYPE` is refused before an entity could be declared (XXE, billion laughs), as the
//! PHP twin's `Package::read()` does. It checks well-formedness (matching tags, one root, valid
//! characters, no stray text) the way libxml2 does for the documents an XLSX holds, normalises
//! line ends and attribute whitespace as XML requires, and resolves namespace prefixes for
//! attributes (`r:id`).

mod reader;
mod writer;

pub(crate) use reader::{Element, Event, XmlError, XmlReader};
pub(crate) use writer::XmlWriter;
