//! Parser and writer for Valve's text KeyValues format (VDF / ACF).
//!
//! The format is a tree of quoted keys mapped to either a quoted string or a
//! `{ ... }` block. Key order is preserved so a parsed file can be written
//! back without reshuffling it (needed later for Steam's own config files).


use std::fmt::Write as _;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum VdfError {
    #[error("line {line}: unexpected end of file")]
    UnexpectedEof { line: usize },
    #[error("line {line}: unexpected '{found}'")]
    Unexpected { line: usize, found: String },
    #[error("line {line}: unterminated string")]
    UnterminatedString { line: usize },
    #[error("file has no root key")]
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Obj(Vec<(String, Value)>),
}

impl Value {
    /// Child lookup. Steam is inconsistent about key case, so this ignores it.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(items) => items
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            Value::Str(_) => None,
        }
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        match self {
            Value::Obj(items) => items
                .iter_mut()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            Value::Str(_) => None,
        }
    }

    /// Walk a path of nested keys.
    pub fn path(&self, keys: &[&str]) -> Option<&Value> {
        keys.iter().try_fold(self, |v, k| v.get(k))
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            Value::Obj(_) => None,
        }
    }

    pub fn str_at(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str)
    }

    pub fn entries(&self) -> &[(String, Value)] {
        match self {
            Value::Obj(items) => items,
            Value::Str(_) => &[],
        }
    }

    /// Set `key` to `value`, replacing an existing entry or appending a new one.
    /// Does nothing if `self` is a string.
    pub fn set(&mut self, key: &str, value: Value) {
        if let Value::Obj(items) = self {
            match items.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
                Some(entry) => entry.1 = value,
                None => items.push((key.to_owned(), value)),
            }
        }
    }

    /// Remove every entry called `key`. Does nothing if `self` is a string.
    pub fn remove(&mut self, key: &str) {
        if let Value::Obj(items) = self {
            items.retain(|(k, _)| !k.eq_ignore_ascii_case(key));
        }
    }

    /// Get the block at `key`, creating an empty one if missing. Returns
    /// `None` if `self` or the existing entry is a string.
    pub fn obj_entry(&mut self, key: &str) -> Option<&mut Value> {
        if self.get(key).is_none() {
            self.set(key, Value::Obj(Vec::new()));
        }
        match self.get_mut(key) {
            Some(v @ Value::Obj(_)) => Some(v),
            _ => None,
        }
    }
}

/// A parsed document: one root key and its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub key: String,
    pub value: Value,
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Str(String),
    Open,
    Close,
}

struct Lexer<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    line: usize,
}

impl<'a> Lexer<'a> {
    fn new(input: &'a str) -> Self {
        // Some Steam files start with a UTF-8 byte order mark.
        let input = input.strip_prefix('\u{feff}').unwrap_or(input);
        Self {
            chars: input.chars().peekable(),
            line: 1,
        }
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.next();
        if c == Some('\n') {
            self.line += 1;
        }
        c
    }

    fn skip_trivia(&mut self) {
        while let Some(&c) = self.chars.peek() {
            if c.is_whitespace() {
                self.bump();
            } else if c == '/' {
                // `//` comment (a lone `/` is also treated as one, as Valve does).
                while let Some(c) = self.bump() {
                    if c == '\n' {
                        break;
                    }
                }
            } else if c == '[' {
                // Platform conditional such as `[$WIN32]`; ignored.
                while let Some(c) = self.bump() {
                    if c == ']' || c == '\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn next(&mut self) -> Result<Option<Token>, VdfError> {
        self.skip_trivia();
        let Some(c) = self.bump() else {
            return Ok(None);
        };
        match c {
            '{' => Ok(Some(Token::Open)),
            '}' => Ok(Some(Token::Close)),
            '"' => {
                let start = self.line;
                let mut s = String::new();
                loop {
                    match self.bump() {
                        None => return Err(VdfError::UnterminatedString { line: start }),
                        Some('"') => break,
                        Some('\\') => match self.bump() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some('\\') => s.push('\\'),
                            Some('"') => s.push('"'),
                            // Unknown escape: keep it verbatim.
                            Some(other) => {
                                s.push('\\');
                                s.push(other);
                            }
                            None => return Err(VdfError::UnterminatedString { line: start }),
                        },
                        Some(other) => s.push(other),
                    }
                }
                Ok(Some(Token::Str(s)))
            }
            other => {
                // Unquoted token: runs until whitespace, a brace or a quote.
                let mut s = String::from(other);
                while let Some(&c) = self.chars.peek() {
                    if c.is_whitespace() || c == '{' || c == '}' || c == '"' {
                        break;
                    }
                    s.push(c);
                    self.bump();
                }
                Ok(Some(Token::Str(s)))
            }
        }
    }
}

/// Nesting limit; real Steam files are under ten levels deep.
const MAX_DEPTH: usize = 128;

fn parse_object(lex: &mut Lexer<'_>, depth: usize) -> Result<Value, VdfError> {
    let mut items = Vec::new();
    loop {
        let key = match lex.next()? {
            None => return Err(VdfError::UnexpectedEof { line: lex.line }),
            Some(Token::Close) => return Ok(Value::Obj(items)),
            Some(Token::Open) => {
                return Err(VdfError::Unexpected {
                    line: lex.line,
                    found: "{".into(),
                })
            }
            Some(Token::Str(k)) => k,
        };
        items.push((key, parse_value(lex, depth)?));
    }
}

fn parse_value(lex: &mut Lexer<'_>, depth: usize) -> Result<Value, VdfError> {
    match lex.next()? {
        None => Err(VdfError::UnexpectedEof { line: lex.line }),
        Some(Token::Str(s)) => Ok(Value::Str(s)),
        Some(Token::Open) if depth < MAX_DEPTH => parse_object(lex, depth + 1),
        Some(Token::Open) => Err(VdfError::Unexpected {
            line: lex.line,
            found: "{ (nested too deeply)".into(),
        }),
        Some(Token::Close) => Err(VdfError::Unexpected {
            line: lex.line,
            found: "}".into(),
        }),
    }
}

pub fn parse(input: &str) -> Result<Document, VdfError> {
    let mut lex = Lexer::new(input);
    let key = match lex.next()? {
        None => return Err(VdfError::Empty),
        Some(Token::Str(k)) => k,
        Some(Token::Open) => {
            return Err(VdfError::Unexpected {
                line: lex.line,
                found: "{".into(),
            })
        }
        Some(Token::Close) => {
            return Err(VdfError::Unexpected {
                line: lex.line,
                found: "}".into(),
            })
        }
    };
    let value = parse_value(&mut lex, 0)?;
    Ok(Document { key, value })
}

/// Steam's own writer escapes only backslashes and quotes; newlines and
/// tabs inside a value are written as they are (its controller bindings in
/// config.vdf span several lines). Matching that keeps an unchanged file
/// byte-for-byte identical when written back.
fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
}

fn write_entry(key: &str, value: &Value, indent: usize, out: &mut String) {
    let tabs = "\t".repeat(indent);
    out.push_str(&tabs);
    out.push('"');
    escape(key, out);
    out.push('"');
    match value {
        Value::Str(s) => {
            out.push_str("\t\t\"");
            escape(s, out);
            out.push_str("\"\n");
        }
        Value::Obj(items) => {
            let _ = write!(out, "\n{tabs}{{\n");
            for (k, v) in items {
                write_entry(k, v, indent + 1, out);
            }
            let _ = writeln!(out, "{tabs}}}");
        }
    }
}

/// Serialize in the same layout Steam writes (tabs, braces on their own line).
pub fn to_string(doc: &Document) -> String {
    let mut out = String::new();
    write_entry(&doc.key, &doc.value, 0, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACF: &str = r#""AppState"
{
	"appid"		"730"
	"Universe"		"1"
	"name"		"Counter-Strike 2"
	"installdir"		"Counter-Strike Global Offensive"
	"SizeOnDisk"		"71088487154"
	"InstalledDepots"
	{
		"731"
		{
			"manifest"		"3950551130710212163"
			"size"		"8"
		}
	}
	"UserConfig"
	{
	}
}
"#;

    #[test]
    fn parses_acf() {
        let doc = parse(ACF).expect("parse");
        assert_eq!(doc.key, "AppState");
        assert_eq!(doc.value.str_at("appid"), Some("730"));
        assert_eq!(doc.value.str_at("name"), Some("Counter-Strike 2"));
        assert_eq!(
            doc.value
                .path(&["InstalledDepots", "731", "size"])
                .and_then(Value::as_str),
            Some("8")
        );
        assert_eq!(doc.value.get("UserConfig"), Some(&Value::Obj(vec![])));
    }

    #[test]
    fn lookup_ignores_key_case() {
        let doc = parse(ACF).expect("parse");
        assert_eq!(doc.value.str_at("APPID"), Some("730"));
        assert_eq!(doc.value.str_at("sizeondisk"), Some("71088487154"));
        assert_eq!(doc.value.str_at("missing"), None);
    }

    #[test]
    fn round_trips_steam_layout() {
        let doc = parse(ACF).expect("parse");
        assert_eq!(to_string(&doc), ACF);
    }

    #[test]
    fn handles_escapes() {
        let src = r#""root" { "path" "C:\\Games\\Half \"Life\"" "multi" "a\nb\tc" "odd" "50\% off" }"#;
        let doc = parse(src).expect("parse");
        assert_eq!(doc.value.str_at("path"), Some(r#"C:\Games\Half "Life""#));
        assert_eq!(doc.value.str_at("multi"), Some("a\nb\tc"));
        assert_eq!(doc.value.str_at("odd"), Some(r"50\% off"));
        // Escapes survive a write and re-parse.
        let again = parse(&to_string(&doc)).expect("reparse");
        assert_eq!(again, doc);
    }

    #[test]
    fn handles_comments_conditionals_and_unquoted_tokens() {
        let src = r#"
// leading comment
"compatibilitytools"
{
  "compat_tools"
  {
    "Proton-GE Latest" // Internal name of this tool
    {
      // a comment line with "quotes" and { braces }
      "install_path" "."
      display_name   GE-Proton
      "from_oslist"  "windows" [$WIN32]
    }
  }
}"#;
        let doc = parse(src).expect("parse");
        let tool = doc
            .value
            .path(&["compat_tools", "Proton-GE Latest"])
            .expect("tool block");
        assert_eq!(tool.str_at("install_path"), Some("."));
        assert_eq!(tool.str_at("display_name"), Some("GE-Proton"));
        assert_eq!(tool.str_at("from_oslist"), Some("windows"));
        assert_eq!(tool.entries().len(), 3);
    }

    #[test]
    fn keeps_duplicate_keys_and_order() {
        let doc = parse(r#""r" { "b" "1" "a" "2" "b" "3" }"#).expect("parse");
        let keys: Vec<&str> = doc.value.entries().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["b", "a", "b"]);
        assert_eq!(doc.value.str_at("b"), Some("1"));
    }

    #[test]
    fn strips_byte_order_mark() {
        let doc = parse("\u{feff}\"r\" { \"k\" \"v\" }").expect("parse");
        assert_eq!(doc.value.str_at("k"), Some("v"));
    }

    #[test]
    fn reports_errors_with_line_numbers() {
        assert_eq!(parse(""), Err(VdfError::Empty));
        assert_eq!(parse("  // only a comment\n"), Err(VdfError::Empty));
        assert_eq!(
            parse("\"r\"\n{\n\"k\" \"v\"\n"),
            Err(VdfError::UnexpectedEof { line: 4 })
        );
        assert_eq!(
            parse("\"r\"\n{\n\"k\" \"never closed\n}"),
            Err(VdfError::UnterminatedString { line: 3 })
        );
        assert_eq!(
            parse("\"r\"\n{\n\"k\" }\n}"),
            Err(VdfError::Unexpected {
                line: 3,
                found: "}".into()
            })
        );
        assert_eq!(
            parse("{ }"),
            Err(VdfError::Unexpected {
                line: 1,
                found: "{".into()
            })
        );
    }

    #[test]
    fn rejects_runaway_nesting_without_overflowing_the_stack() {
        let src = format!("\"r\" {}", "{ \"k\" ".repeat(10_000));
        assert!(matches!(parse(&src), Err(VdfError::Unexpected { .. })));
    }

    #[test]
    fn set_and_obj_entry_edit_in_place() {
        let mut doc = parse(r#""r" { "apps" { "730" { "LaunchOptions" "-novid" } } }"#).expect("parse");
        let app = doc
            .value
            .obj_entry("apps")
            .and_then(|a| a.obj_entry("440"))
            .expect("create block");
        app.set("LaunchOptions", Value::Str("gamemoderun %command%".into()));
        let cs = doc
            .value
            .get_mut("apps")
            .and_then(|a| a.get_mut("730"))
            .expect("existing block");
        cs.set("launchoptions", Value::Str("-vulkan".into()));

        assert_eq!(
            doc.value
                .path(&["apps", "440", "LaunchOptions"])
                .and_then(Value::as_str),
            Some("gamemoderun %command%")
        );
        let cs = doc.value.path(&["apps", "730"]).expect("730");
        assert_eq!(cs.entries().len(), 1, "set must replace, not duplicate");
        assert_eq!(cs.str_at("LaunchOptions"), Some("-vulkan"));
    }
}
