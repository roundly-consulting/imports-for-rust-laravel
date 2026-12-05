//! The pull parser.

use std::collections::HashMap;
use std::io::{self, BufRead};

/// The deepest nesting accepted: libxml2's default (`xmlParserMaxDepth`, no `XML_PARSE_HUGE`).
pub(crate) const MAX_DEPTH: usize = 256;
/// The longest text, attribute, CDATA, comment or PI node accepted: libxml2's `XML_MAX_TEXT_LENGTH`.
pub(crate) const MAX_TEXT: usize = 10_000_000;

/// Why a document can't be read.
#[derive(Debug)]
pub(crate) enum XmlError {
    /// Not well-formed XML.
    Malformed,
    /// A `<!DOCTYPE`: refused outright.
    Doctype,
    /// The underlying stream failed (a crossed byte budget, a CRC mismatch, …).
    Io(io::Error),
}

impl From<io::Error> for XmlError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// One attribute: its qualified name, local name, resolved namespace URI and value.
#[derive(Debug, Clone)]
pub(crate) struct Attribute {
    pub(crate) name: String,
    pub(crate) local: String,
    pub(crate) namespace: Option<String>,
    pub(crate) value: String,
}

/// A start tag.
#[derive(Debug, Clone)]
pub(crate) struct Element {
    /// The local name (prefix dropped).
    pub(crate) local: String,
    /// The attributes.
    pub(crate) attributes: Vec<Attribute>,
    /// A self-closing tag (`<a/>`): no end event follows.
    pub(crate) empty: bool,
    /// The element's depth (the root is 0).
    pub(crate) depth: usize,
}

impl Element {
    /// The value of the attribute with this qualified name.
    pub(crate) fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|attribute| attribute.name == name)
            .map(|attribute| attribute.value.as_str())
    }

    /// The value of the attribute with this local name in a namespace whose URI ends with
    /// `namespace_suffix` (`r:id` in the transitional or the strict relationships namespace).
    pub(crate) fn attr_ns(&self, local: &str, namespace_suffix: &str) -> Option<&str> {
        self.attributes
            .iter()
            .filter(|attribute| {
                attribute.local == local
                    && attribute
                        .namespace
                        .as_deref()
                        .is_some_and(|namespace| namespace.ends_with(namespace_suffix))
            })
            .map(|attribute| attribute.value.as_str())
            .next_back()
    }
}

/// One parse event.
#[derive(Debug, Clone)]
pub(crate) enum Event {
    /// A start tag (or a self-closing one).
    Start(Element),
    /// An end tag, with the local name and depth of its element.
    End {
        /// The local name.
        local: String,
        /// The depth.
        depth: usize,
    },
    /// Character data (text or CDATA), entity-decoded.
    Text(String),
}

/// A streaming XML reader over any buffered source.
pub(crate) struct XmlReader<R> {
    source: R,
    /// Open elements: qualified name and the prefixes they declared.
    stack: Vec<(String, Vec<String>)>,
    /// Prefix → the URIs declared for it, innermost last.
    namespaces: HashMap<String, Vec<String>>,
    seen_root: bool,
    done: bool,
    started: bool,
    peeked: Option<u8>,
}

impl<R> std::fmt::Debug for XmlReader<R> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XmlReader")
            .field("depth", &self.stack.len())
            .finish_non_exhaustive()
    }
}

fn is_xml_char(character: char) -> bool {
    matches!(character as u32, 0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x0010_FFFF)
}

fn is_name_byte(byte: u8) -> bool {
    !matches!(
        byte,
        b' ' | b'\t' | b'\r' | b'\n' | b'<' | b'>' | b'/' | b'=' | b'"' | b'\'' | b'&' | b'!' | b'?'
    )
}

impl<R: BufRead> XmlReader<R> {
    pub(crate) fn new(source: R) -> Self {
        Self {
            source,
            stack: Vec::new(),
            namespaces: HashMap::new(),
            seen_root: false,
            done: false,
            started: false,
            peeked: None,
        }
    }

    fn peek(&mut self) -> Result<Option<u8>, XmlError> {
        if self.peeked.is_none() {
            let buffer = self.source.fill_buf()?;
            if let Some(byte) = buffer.first().copied() {
                self.source.consume(1);
                self.peeked = Some(byte);
            }
        }
        Ok(self.peeked)
    }

    fn next_byte(&mut self) -> Result<Option<u8>, XmlError> {
        let byte = self.peek()?;
        self.peeked = None;
        Ok(byte)
    }

    fn expect_byte(&mut self) -> Result<u8, XmlError> {
        self.next_byte()?.ok_or(XmlError::Malformed)
    }

    fn skip_whitespace(&mut self) -> Result<(), XmlError> {
        while let Some(byte) = self.peek()? {
            if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
                self.peeked = None;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn read_name(&mut self) -> Result<String, XmlError> {
        let mut name = Vec::new();
        while let Some(byte) = self.peek()? {
            if !is_name_byte(byte) {
                break;
            }
            name.push(byte);
            self.peeked = None;
            if name.len() > 1024 {
                return Err(XmlError::Malformed);
            }
        }
        let first = *name.first().ok_or(XmlError::Malformed)?;
        if first.is_ascii_digit() || first == b'-' || first == b'.' {
            return Err(XmlError::Malformed);
        }
        String::from_utf8(name).map_err(|_| XmlError::Malformed)
    }

    /// Reads up to and including `terminator`, returning what came before it.
    fn read_until(&mut self, terminator: &[u8]) -> Result<Vec<u8>, XmlError> {
        let mut bytes = Vec::new();
        loop {
            let byte = self.expect_byte()?;
            bytes.push(byte);
            if bytes.len() > MAX_TEXT + terminator.len() {
                return Err(XmlError::Malformed);
            }
            if bytes.ends_with(terminator) {
                bytes.truncate(bytes.len() - terminator.len());
                return Ok(bytes);
            }
        }
    }

    /// Decodes `&...;` after the `&`.
    fn entity(&mut self, out: &mut String) -> Result<(), XmlError> {
        let mut name = Vec::new();
        loop {
            let byte = self.expect_byte()?;
            if byte == b';' {
                break;
            }
            name.push(byte);
            if name.len() > 12 {
                return Err(XmlError::Malformed);
            }
        }
        let character = match name.as_slice() {
            b"lt" => '<',
            b"gt" => '>',
            b"amp" => '&',
            b"quot" => '"',
            b"apos" => '\'',
            [b'#', b'x', hex @ ..] => {
                let text = std::str::from_utf8(hex).map_err(|_| XmlError::Malformed)?;
                if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return Err(XmlError::Malformed);
                }
                char::from_u32(u32::from_str_radix(text, 16).map_err(|_| XmlError::Malformed)?)
                    .ok_or(XmlError::Malformed)?
            }
            [b'#', decimal @ ..] => {
                let text = std::str::from_utf8(decimal).map_err(|_| XmlError::Malformed)?;
                if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(XmlError::Malformed);
                }
                char::from_u32(text.parse::<u32>().map_err(|_| XmlError::Malformed)?).ok_or(XmlError::Malformed)?
            }
            _ => return Err(XmlError::Malformed),
        };
        if !is_xml_char(character) {
            return Err(XmlError::Malformed);
        }
        out.push(character);
        Ok(())
    }

    /// Appends raw bytes (already line-normalised) as validated characters.
    fn push_raw(out: &mut String, raw: &[u8]) -> Result<(), XmlError> {
        let text = std::str::from_utf8(raw).map_err(|_| XmlError::Malformed)?;
        if !text.chars().all(is_xml_char) {
            return Err(XmlError::Malformed);
        }
        out.push_str(text);
        Ok(())
    }

    /// Normalises `\r\n` and lone `\r` to `\n` in raw bytes.
    fn normalize_line_ends(raw: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(raw.len());
        let mut index = 0;
        while index < raw.len() {
            if raw[index] == b'\r' {
                out.push(b'\n');
                if raw.get(index + 1) == Some(&b'\n') {
                    index += 1;
                }
            } else {
                out.push(raw[index]);
            }
            index += 1;
        }
        out
    }

    fn text(&mut self, first: u8) -> Result<String, XmlError> {
        let mut out = String::new();
        let mut raw = vec![first];
        if first == b'&' {
            raw.clear();
            self.entity(&mut out)?;
        }
        while let Some(byte) = self.peek()? {
            match byte {
                b'<' => break,
                b'&' => {
                    self.peeked = None;
                    Self::push_raw(&mut out, &Self::normalize_line_ends(&raw))?;
                    raw.clear();
                    self.entity(&mut out)?;
                }
                _ => {
                    self.peeked = None;
                    raw.push(byte);
                }
            }
            if out.len() + raw.len() > MAX_TEXT {
                return Err(XmlError::Malformed);
            }
        }
        if raw.windows(3).any(|window| window == b"]]>") {
            return Err(XmlError::Malformed);
        }
        Self::push_raw(&mut out, &Self::normalize_line_ends(&raw))?;
        Ok(out)
    }

    fn attribute_value(&mut self) -> Result<String, XmlError> {
        let quote = self.expect_byte()?;
        if quote != b'"' && quote != b'\'' {
            return Err(XmlError::Malformed);
        }
        let mut out = String::new();
        let mut raw = Vec::new();
        loop {
            let byte = self.expect_byte()?;
            match byte {
                _ if byte == quote => break,
                b'<' => return Err(XmlError::Malformed),
                b'&' => {
                    let normalized: Vec<u8> = Self::normalize_line_ends(&raw)
                        .into_iter()
                        .map(|byte| if matches!(byte, b'\t' | b'\n') { b' ' } else { byte })
                        .collect();
                    Self::push_raw(&mut out, &normalized)?;
                    raw.clear();
                    self.entity(&mut out)?;
                }
                _ => raw.push(byte),
            }
            if out.len() + raw.len() > MAX_TEXT {
                return Err(XmlError::Malformed);
            }
        }
        let normalized: Vec<u8> = Self::normalize_line_ends(&raw)
            .into_iter()
            .map(|byte| if matches!(byte, b'\t' | b'\n') { b' ' } else { byte })
            .collect();
        Self::push_raw(&mut out, &normalized)?;
        Ok(out)
    }

    fn resolve(&self, prefix: &str) -> Option<String> {
        if prefix == "xml" {
            return Some("http://www.w3.org/XML/1998/namespace".to_owned());
        }
        self.namespaces.get(prefix).and_then(|uris| uris.last()).cloned()
    }

    /// Opens the scope of an element's declarations.
    fn declare(&mut self, declarations: Vec<(String, String)>) -> Vec<String> {
        let mut prefixes = Vec::with_capacity(declarations.len());
        for (prefix, uri) in declarations {
            self.namespaces.entry(prefix.clone()).or_default().push(uri);
            prefixes.push(prefix);
        }
        prefixes
    }

    /// Closes the scope [`declare`](Self::declare) opened.
    fn undeclare(&mut self, prefixes: &[String]) {
        for prefix in prefixes {
            if let Some(uris) = self.namespaces.get_mut(prefix) {
                uris.pop();
                if uris.is_empty() {
                    self.namespaces.remove(prefix);
                }
            }
        }
    }

    fn start_tag(&mut self) -> Result<Event, XmlError> {
        if self.done || (self.seen_root && self.stack.is_empty()) || self.stack.len() >= MAX_DEPTH {
            return Err(XmlError::Malformed);
        }
        let name = self.read_name()?;
        let mut raw_attributes: Vec<(String, String)> = Vec::new();
        let empty;
        loop {
            let before = self.peek()?;
            self.skip_whitespace()?;
            match self.peek()? {
                Some(b'/') => {
                    self.peeked = None;
                    if self.expect_byte()? != b'>' {
                        return Err(XmlError::Malformed);
                    }
                    empty = true;
                    break;
                }
                Some(b'>') => {
                    self.peeked = None;
                    empty = false;
                    break;
                }
                Some(_) => {
                    // Attributes are separated by whitespace.
                    if !matches!(before, Some(b' ' | b'\t' | b'\r' | b'\n')) {
                        return Err(XmlError::Malformed);
                    }
                    let attribute = self.read_name()?;
                    self.skip_whitespace()?;
                    if self.expect_byte()? != b'=' {
                        return Err(XmlError::Malformed);
                    }
                    self.skip_whitespace()?;
                    let value = self.attribute_value()?;
                    if raw_attributes.iter().any(|(existing, _)| *existing == attribute) || raw_attributes.len() > 256 {
                        return Err(XmlError::Malformed);
                    }
                    raw_attributes.push((attribute, value));
                }
                None => return Err(XmlError::Malformed),
            }
        }
        let declarations: Vec<(String, String)> = raw_attributes
            .iter()
            .filter_map(|(attribute, value)| {
                if attribute == "xmlns" {
                    Some((String::new(), value.clone()))
                } else {
                    attribute
                        .strip_prefix("xmlns:")
                        .map(|prefix| (prefix.to_owned(), value.clone()))
                }
            })
            .collect();
        let prefixes = self.declare(declarations);
        let mut attributes = Vec::with_capacity(raw_attributes.len());
        for (attribute, value) in raw_attributes {
            let (namespace, local) = match attribute.split_once(':') {
                Some(("xmlns", local)) => (Some("http://www.w3.org/2000/xmlns/".to_owned()), local.to_owned()),
                Some((prefix, local)) => (Some(self.resolve(prefix).ok_or(XmlError::Malformed)?), local.to_owned()),
                None => (None, attribute.clone()),
            };
            attributes.push(Attribute {
                name: attribute,
                local,
                namespace,
                value,
            });
        }
        let local = match name.split_once(':') {
            Some((prefix, local)) => {
                self.resolve(prefix).ok_or(XmlError::Malformed)?;
                local.to_owned()
            }
            None => name.clone(),
        };
        self.seen_root = true;
        let depth = self.stack.len();
        if empty {
            self.undeclare(&prefixes);
            if depth == 0 {
                self.done = true;
            }
        } else {
            self.stack.push((name, prefixes));
        }
        Ok(Event::Start(Element {
            local,
            attributes,
            empty,
            depth,
        }))
    }

    fn end_tag(&mut self) -> Result<Event, XmlError> {
        let name = self.read_name()?;
        self.skip_whitespace()?;
        if self.expect_byte()? != b'>' {
            return Err(XmlError::Malformed);
        }
        let (open, prefixes) = self.stack.pop().ok_or(XmlError::Malformed)?;
        if open != name {
            return Err(XmlError::Malformed);
        }
        self.undeclare(&prefixes);
        if self.stack.is_empty() {
            self.done = true;
        }
        let local = name
            .split_once(':')
            .map_or(name.as_str(), |(_, local)| local)
            .to_owned();
        Ok(Event::End {
            local,
            depth: self.stack.len(),
        })
    }

    /// The next event, or `None` at the end of a well-formed document.
    pub(crate) fn next(&mut self) -> Result<Option<Event>, XmlError> {
        if !self.started {
            self.started = true;
            // A UTF-8 byte order mark.
            if self.peek()? == Some(0xEF) {
                self.peeked = None;
                if self.expect_byte()? != 0xBB || self.expect_byte()? != 0xBF {
                    return Err(XmlError::Malformed);
                }
            }
        }
        loop {
            let Some(byte) = self.next_byte()? else {
                return if self.seen_root && self.stack.is_empty() {
                    Ok(None)
                } else {
                    Err(XmlError::Malformed)
                };
            };
            if byte != b'<' {
                let text = self.text(byte)?;
                if self.stack.is_empty() {
                    if text
                        .chars()
                        .all(|character| matches!(character, ' ' | '\t' | '\n' | '\r'))
                    {
                        continue;
                    }
                    return Err(XmlError::Malformed);
                }
                return Ok(Some(Event::Text(text)));
            }
            match self.peek()? {
                Some(b'/') => {
                    self.peeked = None;
                    return self.end_tag().map(Some);
                }
                Some(b'?') => {
                    self.peeked = None;
                    self.read_until(b"?>")?;
                }
                Some(b'!') => {
                    self.peeked = None;
                    match self.peek()? {
                        Some(b'-') => {
                            self.peeked = None;
                            if self.expect_byte()? != b'-' {
                                return Err(XmlError::Malformed);
                            }
                            let comment = self.read_until(b"-->")?;
                            if comment.windows(2).any(|window| window == b"--") {
                                return Err(XmlError::Malformed);
                            }
                        }
                        Some(b'[') => {
                            self.peeked = None;
                            let marker = [
                                self.expect_byte()?,
                                self.expect_byte()?,
                                self.expect_byte()?,
                                self.expect_byte()?,
                                self.expect_byte()?,
                                self.expect_byte()?,
                            ];
                            if &marker != b"CDATA[" || self.stack.is_empty() {
                                return Err(XmlError::Malformed);
                            }
                            let data = self.read_until(b"]]>")?;
                            let mut out = String::new();
                            Self::push_raw(&mut out, &Self::normalize_line_ends(&data))?;
                            return Ok(Some(Event::Text(out)));
                        }
                        Some(b'D' | b'd') => return Err(XmlError::Doctype),
                        _ => return Err(XmlError::Malformed),
                    }
                }
                Some(_) => return self.start_tag().map(Some),
                None => return Err(XmlError::Malformed),
            }
        }
    }

    /// The text inside the element just started (non-empty), consuming through its end tag:
    /// `XMLReader`'s `readString()`.
    pub(crate) fn read_string(&mut self) -> Result<String, XmlError> {
        let depth = self.stack.len();
        let mut text = String::new();
        while let Some(event) = self.next()? {
            match event {
                Event::Text(chunk) => {
                    if text.len() + chunk.len() > MAX_TEXT {
                        return Err(XmlError::Malformed);
                    }
                    text.push_str(&chunk);
                }
                Event::End { depth: end, .. } if end + 1 == depth => break,
                _ => {}
            }
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    fn events(xml: &str) -> Result<Vec<String>, XmlError> {
        let mut reader = XmlReader::new(xml.as_bytes());
        let mut out = Vec::new();
        while let Some(event) = reader.next()? {
            out.push(match event {
                Event::Start(element) => {
                    let mut text = format!("<{}", element.local);
                    for attribute in &element.attributes {
                        text.push(' ');
                        text.push_str(&attribute.name);
                        text.push('=');
                        text.push_str(&attribute.value);
                    }
                    text.push_str(if element.empty { "/>" } else { ">" });
                    text
                }
                Event::End { local, .. } => format!("</{local}>"),
                Event::Text(text) => text,
            });
        }
        Ok(out)
    }

    #[test]
    fn it_reads_elements_text_and_entities() {
        let parsed = events("<?xml version=\"1.0\"?>\n<a x=\"1&amp;2\"><b/>t&lt;&#233;&#x10D;<![CDATA[<raw>]]></a>")
            .unwrap_or_default();
        assert_eq!(parsed, ["<a x=1&2>", "<b/>", "t<éč", "<raw>", "</a>"]);
    }

    #[test]
    fn it_normalises_line_ends_and_attribute_whitespace() {
        let parsed = events("<a v=\"x\ty\r\nz\">1\r\n2\r3&#13;</a>").unwrap_or_default();
        assert_eq!(parsed, ["<a v=x y z>", "1\n2\n3\r", "</a>"]);
    }

    #[test]
    fn it_refuses_what_libxml_refuses() {
        for bad in [
            "<!DOCTYPE a [<!ENTITY x \"y\">]><a/>",
            "<a>",
            "<a></b>",
            "<a/><b/>",
            "text<a/>",
            "<a>&x;</a>",
            "<a>&#0;</a>",
            "<a>\u{1}</a>",
            "<a x=\"1\" x=\"2\"/>",
            "<a x=\"<\"/>",
            "",
            "<p:a/>",
            "<a>]]></a>",
        ] {
            assert!(events(bad).is_err(), "accepted {bad:?}");
        }
        assert!(matches!(events("<!DOCTYPE a><a/>"), Err(XmlError::Doctype)));
    }

    #[test]
    fn it_resolves_attribute_namespaces() {
        let xml = "<w xmlns:r=\"http://x/relationships\"><s r:id=\"rId1\" id=\"no\"/></w>";
        let mut reader = XmlReader::new(xml.as_bytes());
        let mut found = None;
        while let Ok(Some(event)) = reader.next() {
            if let Event::Start(element) = event
                && element.local == "s"
            {
                found = element.attr_ns("id", "/relationships").map(str::to_owned);
            }
        }
        assert_eq!(found.as_deref(), Some("rId1"));
    }

    #[test]
    fn it_refuses_nesting_past_libxml_depth() {
        let deep = |levels: usize| format!("{}{}", "<a>".repeat(levels), "</a>".repeat(levels));
        assert!(events(&deep(MAX_DEPTH)).is_ok());
        assert!(matches!(events(&deep(MAX_DEPTH + 1)), Err(XmlError::Malformed)));
        assert!(matches!(events(&"<a>".repeat(300)), Err(XmlError::Malformed)));
    }

    #[test]
    fn it_refuses_nodes_past_libxml_size() {
        let big = "x".repeat(MAX_TEXT + 1);
        for xml in [
            format!("<a>{big}</a>"),
            format!("<a v=\"{big}\"/>"),
            format!("<a><![CDATA[{big}]]></a>"),
            format!("<a><!--{big}--></a>"),
            format!("<a><?p {big}?></a>"),
            format!("<a>{}&amp;{}</a>", "x".repeat(MAX_TEXT / 2), "x".repeat(MAX_TEXT / 2)),
        ] {
            assert!(matches!(events(&xml), Err(XmlError::Malformed)));
        }
        assert!(events(&format!("<a>{}</a>", "x".repeat(MAX_TEXT))).is_ok());
        let split = format!("<a><t>{0}<!--c-->{0}</t></a>", "x".repeat(MAX_TEXT / 2 + 1));
        let mut reader = XmlReader::new(split.as_bytes());
        let _ = reader.next();
        let _ = reader.next();
        assert!(matches!(reader.read_string(), Err(XmlError::Malformed)));
    }

    #[test]
    fn it_resolves_prefixes_without_walking_every_scope() {
        // 254 scopes declaring 200 prefixes each, then leaves using the root's prefix: a walk over
        // every open scope per name is ~1G comparisons; a prefix map is one lookup each.
        let declarations = (0..200).fold(String::new(), |mut text, index| {
            let _ = write!(text, " xmlns:q{index}=\"urn:{index}\"");
            text
        });
        let attributes = (0..200).fold(String::new(), |mut text, index| {
            let _ = write!(text, " p:a{index}=\"v\"");
            text
        });
        let xml = format!(
            "<p:r xmlns:p=\"urn:p\">{}{}{}</p:r>",
            format!("<b{declarations}>").repeat(MAX_DEPTH - 2),
            format!("<p:c{attributes}/>").repeat(100),
            "</b>".repeat(MAX_DEPTH - 2),
        );
        let started = std::time::Instant::now();
        let mut reader = XmlReader::new(xml.as_bytes());
        let mut namespaces = 0;
        while let Ok(Some(event)) = reader.next() {
            if let Event::Start(element) = event {
                namespaces += element
                    .attributes
                    .iter()
                    .filter(|a| a.namespace.as_deref() == Some("urn:p"))
                    .count();
            }
        }
        assert_eq!(namespaces, 100 * 200);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }
}
