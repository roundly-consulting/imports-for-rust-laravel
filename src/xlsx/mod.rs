//! XLSX: the streaming reader, the writer and their shared pieces (A1 references, number formats,
//! serial dates).

pub(crate) mod reader;
pub(crate) mod support;
mod writer;

pub use support::{CellReference, SerialDate};
pub use writer::{CellValue, ColumnFormat, InputMessage, SheetLayout, XlsxWriter};

#[cfg(test)]
mod hostile;
