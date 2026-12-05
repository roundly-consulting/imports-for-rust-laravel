//! PHP's `json_encode`: slashes escaped, non-ASCII as `\uXXXX` unless `unescaped_unicode`.

use std::fmt::Write;

use serde_json::Value;

/// `json_encode($value)` (with `JSON_UNESCAPED_UNICODE` when `unescaped_unicode`).
pub(crate) fn encode(value: &Value, unescaped_unicode: bool) -> String {
    let mut out = String::new();
    write(&mut out, value, unescaped_unicode);
    out
}

fn write(out: &mut String, value: &Value, unescaped_unicode: bool) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => string(out, text, unescaped_unicode),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write(out, item, unescaped_unicode);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                string(out, key, unescaped_unicode);
                out.push(':');
                write(out, item, unescaped_unicode);
            }
            out.push('}');
        }
    }
}

fn string(out: &mut String, text: &str, unescaped_unicode: bool) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", control as u32);
            }
            other if !other.is_ascii() && (!unescaped_unicode || matches!(other, '\u{2028}' | '\u{2029}')) => {
                let mut units = [0_u16; 2];
                for unit in other.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::encode;

    #[test]
    fn it_writes_what_php_writes() {
        let value = json!({"a/b": "é😀\u{2028}", "n": null, "list": [1, true]});
        assert_eq!(
            encode(&value, false),
            "{\"a\\/b\":\"\\u00e9\\ud83d\\ude00\\u2028\",\"n\":null,\"list\":[1,true]}"
        );
        assert_eq!(
            encode(&value, true),
            "{\"a\\/b\":\"é😀\\u2028\",\"n\":null,\"list\":[1,true]}"
        );
    }
}
