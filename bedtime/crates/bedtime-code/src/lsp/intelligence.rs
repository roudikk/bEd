//! Worker-side validation of hover and completion payloads. Byte ranges refer
//! exclusively to the captured source root, never the current screen layout.
use crate::editor::{CompletionChoice, CompletionEdit, TextEdit};
use crate::lsp::*;
use serde_json::{Value, json};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QueryKind {
    Hover,
    Completion,
    Resolve,
    Signature,
}
impl QueryKind {
    /// Whether its answer is still wanted after the text changes: a
    /// completion list is filtered as you type, so it's answered about the
    /// text it was asked about (`CompletionData::source`) rather than dropped.
    pub fn outlives_edits(self) -> bool {
        matches!(self, Self::Completion | Self::Resolve)
    }
}
#[derive(Clone, Debug)]
pub enum LanguageQuery {
    Hover { byte: usize },
    Completion { byte: usize, context: Value },
    Resolve { byte: usize, item: CompletionData },
    Signature { byte: usize, context: Value },
}
impl LanguageQuery {
    pub fn kind(&self) -> QueryKind {
        match self {
            Self::Hover { .. } => QueryKind::Hover,
            Self::Completion { .. } => QueryKind::Completion,
            Self::Resolve { .. } => QueryKind::Resolve,
            Self::Signature { .. } => QueryKind::Signature,
        }
    }
    pub fn byte(&self) -> usize {
        match self {
            Self::Hover { byte }
            | Self::Completion { byte, .. }
            | Self::Resolve { byte, .. }
            | Self::Signature { byte, .. } => *byte,
        }
    }
}
#[derive(Clone, Debug, Default)]
pub struct Markup {
    pub text: String,
    pub markdown: bool,
}
#[derive(Clone, Debug)]
pub struct Hover {
    pub contents: Markup,
    pub range: Option<Range<usize>>,
}
#[derive(Clone, Debug)]
pub struct CompletionData {
    pub(crate) value: Arc<Value>,
    pub(crate) bytes: usize,
    /// The text it was offered for: its ranges are bytes in it, and resolving
    /// it later is answered about it too.
    pub(crate) source: TextBuffer,
}
#[derive(Clone, Debug)]
pub struct CompletionEntry {
    pub label: String,
    /// LSP's `CompletionItemKind`.
    pub kind: u64,
    pub detail: String,
    pub documentation: Markup,
    pub filter: String,
    pub sort: String,
    /// The edit Enter makes: it inserts, leaving the rest of the word.
    pub edit: CompletionEdit,
    /// Where Tab's edit ends: it replaces the rest of the word.
    pub replace_end: usize,
    /// A command to run once the edit's made (kotlin-lsp inserts this way:
    /// an empty edit, then a command whose edit the server sends back).
    pub command: Option<Value>,
    /// Unmodified server data, retained for completionItem/resolve.
    pub raw: CompletionData,
}
#[derive(Clone, Debug)]
pub struct Completions {
    pub incomplete: bool,
    /// Where it was asked, in `source`.
    pub byte: usize,
    pub source: TextBuffer,
    pub items: Vec<CompletionEntry>,
}
/// Parameter info: the signatures of the call the caret is in.
#[derive(Clone, Debug, Default)]
pub struct SignatureHelp {
    pub signatures: Vec<Signature>,
    pub active: usize,
}
#[derive(Clone, Debug, Default)]
pub struct Signature {
    pub label: String,
    /// The active parameter's bytes in `label`.
    pub parameter: Option<Range<usize>>,
}
#[derive(Debug)]
pub enum Intelligence {
    Hover(Option<Hover>),
    Completion(Completions),
    Resolved(CompletionEntry),
    Signature(Option<SignatureHelp>),
}

fn text(value: &Value, limit: usize) -> Result<String, String> {
    let s = value
        .as_str()
        .ok_or("Expected a string in language response")?;
    if s.len() > limit {
        return Err("Language response text exceeds limit".into());
    }
    Ok(s.to_owned())
}
pub(crate) fn markup(value: &Value) -> Result<Markup, String> {
    if value.is_null() {
        return Ok(Markup::default());
    }
    if value.is_string() {
        return Ok(Markup {
            text: text(value, 64 * 1024)?,
            markdown: false,
        });
    }
    if let Some(values) = value.as_array() {
        let mut result = Markup {
            text: String::new(),
            markdown: true,
        };
        for value in values.iter().take(64) {
            let part = markup(value)?;
            if !result.text.is_empty() {
                result.text.push_str("\n\n");
            }
            result.text.push_str(&part.text);
            if result.text.len() > 64 * 1024 {
                return Err("Hover exceeds 64 KiB".into());
            }
        }
        return Ok(result);
    }
    let body = text(&value["value"], 64 * 1024)?;
    if let Some(language) = value["language"].as_str() {
        return Ok(Markup {
            text: format!(
                "```{}\n{}\n```",
                language.chars().take(64).collect::<String>(),
                body
            ),
            markdown: true,
        });
    }
    Ok(Markup {
        text: body,
        markdown: value["kind"] == "markdown",
    })
}
pub(crate) fn parse_hover(
    value: &Value,
    source: &TextBuffer,
    encoding: Encoding,
) -> Result<Option<Hover>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let mut contents = markup(&value["contents"])?;
    // Legacy Hover.contents strings are Markdown MarkedStrings.
    if value["contents"].is_string() {
        contents.markdown = true;
    }
    let range = value
        .get("range")
        .filter(|v| !v.is_null())
        .map(|v| {
            encoding.range(
                source,
                serde_json::from_value(v.clone()).map_err(|_| "Invalid hover range")?,
            )
        })
        .transpose()?;
    Ok((!contents.text.trim().is_empty()).then_some(Hover { contents, range }))
}
pub(crate) fn parse_completions(
    value: &Value,
    source: &TextBuffer,
    byte: usize,
    encoding: Encoding,
) -> Result<Completions, String> {
    if value.is_null() {
        return Ok(Completions {
            incomplete: false,
            byte,
            source: source.clone(),
            items: vec![],
        });
    }
    let values = value
        .as_array()
        .or_else(|| value["items"].as_array())
        .ok_or("Invalid completion list")?;
    if values.len() > 10000 {
        return Err("Completion list exceeds 10,000 items".into());
    }
    let mut items = Vec::with_capacity(values.len());
    let mut prefixes = std::collections::HashMap::new();
    for value in values {
        // Reject an unusable item without discarding other valid suggestions.
        if let Ok(item) = parse_completion(value, source, byte, encoding) {
            if byte - item.edit.primary.range.start > 16384 {
                continue;
            }
            let prefix = prefixes
                .entry(item.edit.primary.range.start)
                .or_insert_with(|| {
                    source
                        .slice(item.edit.primary.range.start..byte)
                        .to_string()
                        .to_lowercase()
                });
            let filter = item.filter.to_lowercase();
            let mut matching = prefix.chars();
            let mut wanted = matching.next();
            for ch in filter.chars() {
                if wanted == Some(ch) {
                    wanted = matching.next();
                }
            }
            if wanted.is_none() {
                items.push(item);
            }
        }
    }
    items.sort_by(|a, b| a.sort.cmp(&b.sort).then(a.label.cmp(&b.label)));
    Ok(Completions {
        incomplete: value["isIncomplete"] == true,
        byte,
        source: source.clone(),
        items,
    })
}
/// How an item is listed, as IntelliJ lists it: its name, then its
/// parameters (each overload is its own row) and where it's from, then what
/// it gives, at the right.
pub(crate) fn choice(item: &CompletionEntry) -> CompletionChoice {
    let details = &item.raw.value["labelDetails"];
    let detail = details["detail"].as_str().unwrap_or("");
    let description = details["description"].as_str().unwrap_or("");
    // Without label details, the item's detail (a signature, say) goes at
    // the right.
    let description = if description.is_empty() && detail.is_empty() {
        item.detail.lines().next().unwrap_or("")
    } else {
        description
    };
    CompletionChoice {
        kind: kind_name(item.kind).into(),
        label: item.label.as_str().into(),
        detail: detail.into(),
        description: description.into(),
    }
}
fn kind_name(kind: u64) -> &'static str {
    match kind {
        2 | 3 => "fn",
        4 => "ctor",
        5 => "field",
        6 => "var",
        7 => "type",
        8 => "trait",
        9 => "mod",
        10 => "prop",
        11 => "unit",
        12 => "value",
        13 | 20 => "enum",
        14 => "kw",
        15 => "snip",
        17 => "file",
        18 => "ref",
        19 => "dir",
        21 => "const",
        22 => "struct",
        23 => "event",
        24 => "op",
        25 => "T",
        _ => "·",
    }
}
/// A `SignatureHelp` answer: none when there's no call here.
pub(crate) fn parse_signature_help(
    value: &Value,
    encoding: Encoding,
) -> Result<Option<SignatureHelp>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let signatures = value["signatures"]
        .as_array()
        .ok_or("Invalid signature help")?;
    let active_signature = value["activeSignature"].as_u64().unwrap_or(0) as usize;
    let active_parameter = value["activeParameter"].as_u64();
    let mut out = Vec::new();
    for signature in signatures.iter().take(32) {
        let label = text(&signature["label"], 4096)?;
        let index = signature["activeParameter"]
            .as_u64()
            .or(active_parameter)
            .unwrap_or(0) as usize;
        let parameter = signature["parameters"]
            .as_array()
            .and_then(|parameters| parameters.get(index))
            .and_then(|parameter| parameter_range(&label, &parameter["label"], encoding));
        out.push(Signature { label, parameter });
    }
    if out.is_empty() {
        return Ok(None);
    }
    let active = active_signature.min(out.len() - 1);
    Ok(Some(SignatureHelp {
        signatures: out,
        active,
    }))
}
/// A parameter's bytes in its signature's label: given as offsets (in the
/// position encoding) or as its text.
fn parameter_range(label: &str, parameter: &Value, encoding: Encoding) -> Option<Range<usize>> {
    match parameter {
        Value::Array(offsets) => {
            let byte = |at: usize| -> Option<usize> {
                match encoding {
                    Encoding::Utf8 => label.is_char_boundary(at).then_some(at),
                    Encoding::Utf16 => {
                        let mut units = 0;
                        for (byte, ch) in label.char_indices() {
                            if units >= at {
                                return (units == at).then_some(byte);
                            }
                            units += ch.len_utf16();
                        }
                        (units == at).then_some(label.len())
                    }
                }
            };
            let start = byte(offsets.first()?.as_u64()? as usize)?;
            let end = byte(offsets.get(1)?.as_u64()? as usize)?;
            (start <= end).then_some(start..end)
        }
        Value::String(name) if !name.is_empty() => {
            label.find(name.as_str()).map(|at| at..at + name.len())
        }
        _ => None,
    }
}
fn identifier_start(source: &TextBuffer, byte: usize) -> Result<usize, String> {
    if !source.is_char_boundary(byte) {
        return Err("Invalid completion position".into());
    }
    let mut start = byte;
    while start > 0 {
        let (chunk, base) = source.chunk_at(start - 1);
        for ch in chunk[..start - base].chars().rev() {
            if !ch.is_alphanumeric() && ch != '_' {
                return Ok(start);
            }
            start -= ch.len_utf8();
            if byte - start > 16384 {
                return Err("Completion prefix exceeds 16 KiB".into());
            }
        }
    }
    Ok(start)
}
pub(crate) fn parse_completion(
    value: &Value,
    source: &TextBuffer,
    byte: usize,
    encoding: Encoding,
) -> Result<CompletionEntry, String> {
    let label = text(&value["label"], 4096)?;
    let start = identifier_start(source, byte)?;
    let mut range = start..byte;
    let mut replace_end = byte;
    let new_text = if let Some(edit) = value.get("textEdit").filter(|v| !v.is_null()) {
        let raw_range = edit
            .get("range")
            .or_else(|| edit.get("replace"))
            .ok_or("Missing completion edit range")?;
        let protocol: ProtocolRange = serde_json::from_value(raw_range.clone())
            .map_err(|_| "Invalid completion edit range")?;
        if protocol.start.line != protocol.end.line
            || protocol.start.line as usize != source.line_of(byte)
        {
            return Err("Completion replacement must be on the request line".into());
        }
        range = encoding.range(source, protocol)?;
        replace_end = range.end;
        if let Some(insert) = edit.get("insert") {
            let insert = encoding.range(
                source,
                serde_json::from_value(insert.clone())
                    .map_err(|_| "Invalid completion insert range")?,
            )?;
            if insert.start != range.start
                || insert.end > range.end
                || !(insert.start <= byte && byte <= insert.end)
            {
                return Err("Invalid insert/replace completion ranges".into());
            }
            range = insert;
        }
        if !(range.start <= byte && byte <= range.end) {
            return Err("Completion edit does not contain the request position".into());
        }
        text(&edit["newText"], MAX_SOURCE_BYTES)?
    } else {
        text(
            value.get("insertText").unwrap_or(&value["label"]),
            MAX_SOURCE_BYTES,
        )?
    };
    let mut additional = Vec::new();
    if let Some(edits) = value.get("additionalTextEdits").filter(|v| !v.is_null()) {
        let edits = edits
            .as_array()
            .ok_or("Invalid additional completion edits")?;
        if edits.len() > 128 {
            return Err("Too many additional completion edits".into());
        }
        for edit in edits {
            additional.push(TextEdit {
                range: encoding.range(
                    source,
                    serde_json::from_value(edit["range"].clone())
                        .map_err(|_| "Invalid additional edit range")?,
                )?,
                replacement: text(&edit["newText"], MAX_SOURCE_BYTES)?,
            });
        }
    }
    let edit = CompletionEdit {
        primary: TextEdit {
            range,
            replacement: new_text,
        },
        additional,
        snippet: value["insertTextFormat"] == 2,
    };
    // Validate overlapping ranges and snippet syntax before advertising the item.
    edit.prepare(source)?;
    Ok(CompletionEntry {
        kind: value["kind"].as_u64().unwrap_or(0),
        replace_end,
        command: value
            .get("command")
            .filter(|command| command["command"].is_string())
            .cloned(),
        detail: value
            .get("detail")
            .filter(|v| !v.is_null())
            .map(|v| text(v, 16384))
            .transpose()?
            .unwrap_or_default(),
        documentation: markup(&value["documentation"])?,
        filter: value["filterText"].as_str().unwrap_or(&label).to_owned(),
        sort: value["sortText"].as_str().unwrap_or(&label).to_owned(),
        label,
        edit,
        raw: CompletionData {
            value: Arc::new(value.clone()),
            bytes: value.to_string().len(),
            source: source.clone(),
        },
    })
}
/// LSP completion contexts: invoked, trigger character, incomplete refresh.
/// LSP signature help contexts: invoked, typed a trigger, or the text changed
/// while it's shown.
pub fn signature_context(trigger: Option<&str>, showing: bool) -> Value {
    match trigger {
        Some(trigger) => {
            json!({"triggerKind":2,"triggerCharacter":trigger,"isRetrigger":showing})
        }
        None if showing => json!({"triggerKind":3,"isRetrigger":true}),
        None => json!({"triggerKind":1,"isRetrigger":false}),
    }
}
pub fn completion_context(trigger: Option<&str>, incomplete: bool) -> Value {
    if incomplete {
        json!({"triggerKind":3})
    } else if let Some(trigger) = trigger {
        json!({"triggerKind":2,"triggerCharacter":trigger})
    } else {
        json!({"triggerKind":1})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completion_ranges_follow_negotiated_encoding_and_reject_overlap() {
        let source = TextBuffer::from("🙂foo");
        let value = json!({"label":"food","textEdit":{"insert":{"start":{"line":0,"character":2},"end":{"line":0,"character":4}},"replace":{"start":{"line":0,"character":2},"end":{"line":0,"character":5}},"newText":"food"}});
        let item = parse_completion(&value, &source, 6, Encoding::Utf16).unwrap();
        // Enter inserts; Tab replaces to the end of the word.
        assert_eq!(item.edit.primary.range, 4..6);
        assert_eq!(item.replace_end, 7);
        let mut invalid = value.clone();
        invalid["additionalTextEdits"] = json!([{"range":{"start":{"line":0,"character":3},"end":{"line":0,"character":4}},"newText":"x"}]);
        assert!(parse_completion(&invalid, &source, 6, Encoding::Utf16).is_err());
        let mut surrogate = value;
        surrogate["textEdit"]["replace"]["start"]["character"] = json!(1);
        assert!(parse_completion(&surrogate, &source, 6, Encoding::Utf16).is_err());
    }
    #[test]
    fn malformed_completion_does_not_hide_usable_items_or_fail_the_server() {
        let list = json!({"isIncomplete":true,"items":[{"label":"good","insertText":"good"},{"label":"bad","insertText":"${1/a/b/}","insertTextFormat":2}]});
        let result = parse_completions(&list, &TextBuffer::from("g"), 1, Encoding::Utf8).unwrap();
        assert!(result.incomplete);
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].label, "good");
    }
    #[test]
    fn hover_accepts_legacy_content_and_checks_optional_range() {
        let value = json!({"contents":[{"language":"go","value":"func Hello()"},"Documentation"],"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":5}}});
        let hover = parse_hover(&value, &TextBuffer::from("Hello"), Encoding::Utf8)
            .unwrap()
            .unwrap();
        assert!(hover.contents.markdown);
        assert!(hover.contents.text.contains("```go"));
        assert_eq!(hover.range, Some(0..5));
        assert!(
            parse_hover(&Value::Null, &TextBuffer::default(), Encoding::Utf8)
                .unwrap()
                .is_none()
        );
    }
}
