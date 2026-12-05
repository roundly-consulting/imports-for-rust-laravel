//! An XML writer producing the bytes PHP's `XMLWriter` (libxml2) does for the same calls: the same
//! declaration, escaping (text: `& < > "` and CR as `&#13;`; attributes: also tab, LF and CR as
//! character references), self-closing empty elements and the trailing newline.

use std::io::{self, Write};

/// A streaming XML writer.
#[derive(Debug)]
pub(crate) struct XmlWriter<W: Write> {
    out: W,
    /// Open elements: name, and whether the start tag is still open (`<name attr…`).
    stack: Vec<(String, bool)>,
}

impl<W: Write> XmlWriter<W> {
    pub(crate) fn new(out: W) -> Self {
        Self { out, stack: Vec::new() }
    }

    /// `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` and a newline.
    pub(crate) fn start_document(&mut self) -> io::Result<()> {
        self.out
            .write_all(b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n")
    }

    fn close_start_tag(&mut self) -> io::Result<()> {
        if let Some((_, open)) = self.stack.last_mut()
            && *open
        {
            *open = false;
            self.out.write_all(b">")?;
        }
        Ok(())
    }

    pub(crate) fn start_element(&mut self, name: &str) -> io::Result<()> {
        self.close_start_tag()?;
        self.out.write_all(b"<")?;
        self.out.write_all(name.as_bytes())?;
        self.stack.push((name.to_owned(), true));
        Ok(())
    }

    pub(crate) fn attribute(&mut self, name: &str, value: &str) -> io::Result<()> {
        let mut escaped = String::with_capacity(value.len() + name.len() + 4);
        escaped.push(' ');
        escaped.push_str(name);
        escaped.push_str("=\"");
        for character in value.chars() {
            match character {
                '&' => escaped.push_str("&amp;"),
                '<' => escaped.push_str("&lt;"),
                '>' => escaped.push_str("&gt;"),
                '"' => escaped.push_str("&quot;"),
                '\t' => escaped.push_str("&#9;"),
                '\n' => escaped.push_str("&#10;"),
                '\r' => escaped.push_str("&#13;"),
                other => escaped.push(other),
            }
        }
        escaped.push('"');
        self.out.write_all(escaped.as_bytes())
    }

    pub(crate) fn text(&mut self, value: &str) -> io::Result<()> {
        self.close_start_tag()?;
        let mut escaped = String::with_capacity(value.len());
        for character in value.chars() {
            match character {
                '&' => escaped.push_str("&amp;"),
                '<' => escaped.push_str("&lt;"),
                '>' => escaped.push_str("&gt;"),
                '"' => escaped.push_str("&quot;"),
                '\r' => escaped.push_str("&#13;"),
                other => escaped.push(other),
            }
        }
        self.out.write_all(escaped.as_bytes())
    }

    pub(crate) fn end_element(&mut self) -> io::Result<()> {
        if let Some((name, open)) = self.stack.pop() {
            if open {
                self.out.write_all(b"/>")?;
            } else {
                self.out.write_all(b"</")?;
                self.out.write_all(name.as_bytes())?;
                self.out.write_all(b">")?;
            }
        }
        Ok(())
    }

    /// `<name>content</name>`.
    pub(crate) fn write_element(&mut self, name: &str, content: &str) -> io::Result<()> {
        self.start_element(name)?;
        self.text(content)?;
        self.end_element()
    }

    /// Closes every open element and writes the trailing newline.
    pub(crate) fn end_document(&mut self) -> io::Result<()> {
        while !self.stack.is_empty() {
            self.end_element()?;
        }
        self.out.write_all(b"\n")?;
        self.out.flush()
    }

    pub(crate) fn into_inner(self) -> W {
        self.out
    }
}
