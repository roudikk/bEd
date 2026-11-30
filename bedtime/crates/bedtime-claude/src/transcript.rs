//! A conversation as the panel shows it: what you said, what Claude wrote
//! and thought, and each tool it used with what came back. Built from
//! Claude Code's messages as they stream (`stream_event`: text as it's
//! written) and as they end (`assistant`: a tool's whole input; `user`:
//! a tool's result), and from a saved conversation's lines when one is
//! continued.
use serde_json::Value;
use std::collections::HashMap;

/// One thing in the conversation.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// What you said.
    User(String),
    /// What Claude wrote (Markdown).
    Text(String),
    /// What it thought, before writing.
    Thinking(String),
    Tool(Tool),
    /// Something that happened (compacted, an error, interrupted).
    Note { text: String, error: bool },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tool {
    pub id: String,
    pub name: String,
    pub input: Value,
    /// Its input as it streams in, before it's whole.
    pub partial: String,
    pub result: Option<String>,
    pub error: bool,
}

impl Tool {
    /// What it's about in a few words: the command, the file, the pattern.
    pub fn summary(&self) -> String {
        let text = |key: &str| self.input.get(key).and_then(Value::as_str).map(str::to_owned);
        let file = || text("file_path").or_else(|| text("notebook_path")).or_else(|| text("path"));
        let found = match self.name.as_str() {
            "Bash" | "PowerShell" => text("command"),
            "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => file(),
            "Glob" | "Grep" => text("pattern"),
            "WebFetch" => text("url"),
            "WebSearch" => text("query"),
            "Task" | "Agent" => text("description"),
            "TodoWrite" => Some("the to-do list".into()),
            "Skill" => text("skill"),
            _ => None,
        };
        found
            .or_else(file)
            .unwrap_or_default()
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned()
    }
}

/// The conversation, and where streaming text goes.
#[derive(Default)]
pub struct Transcript {
    pub items: Vec<Item>,
    /// What your messages mentioned (files, folders, images), by item: drawn
    /// as chips in them, as in the box.
    pub mentions: HashMap<usize, Vec<bedtime_copilot::mentions::Mention>>,
    /// The message streaming in: its id, and each content block's item.
    streaming: Option<(String, HashMap<u64, usize>)>,
    /// Messages already shown from their stream (their `assistant`
    /// message only completes tool inputs).
    streamed: std::collections::HashSet<String>,
}

impl Transcript {
    pub fn said(&mut self, text: String) {
        self.items.push(Item::User(text));
    }

    /// What you said, with what it mentions.
    pub fn said_with(&mut self, text: String, mentions: Vec<bedtime_copilot::mentions::Mention>) {
        if !mentions.is_empty() {
            self.mentions.insert(self.items.len(), mentions);
        }
        self.items.push(Item::User(text));
    }

    pub fn note(&mut self, text: impl Into<String>, error: bool) {
        self.items.push(Item::Note { text: text.into(), error });
    }

    /// Take in one of Claude Code's messages. Subagents' messages (with a
    /// `parent_tool_use_id`) are left out: their tool shows instead.
    pub fn take(&mut self, message: &Value) {
        if message.get("parent_tool_use_id").is_some_and(|parent| !parent.is_null()) {
            return;
        }
        match message.get("type").and_then(Value::as_str) {
            Some("stream_event") => {
                if let Some(event) = message.get("event") {
                    self.stream(event);
                }
            }
            Some("assistant") => {
                let Some(inner) = message.get("message") else { return };
                let id = inner.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                let streamed = self.streamed.contains(&id);
                for block in blocks(inner) {
                    self.block(block, streamed);
                }
            }
            Some("user") => {
                let Some(inner) = message.get("message") else { return };
                for block in blocks(inner) {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                        self.result(block);
                    }
                }
            }
            Some("system") => match message.get("subtype").and_then(Value::as_str) {
                Some("compact_boundary") => self.note("The conversation was compacted", false),
                Some("api_retry") => {}
                _ => {}
            },
            _ => {}
        }
    }

    fn stream(&mut self, event: &Value) {
        let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
        match event.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                let id = event
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                self.streamed.insert(id.clone());
                self.streaming = Some((id, HashMap::new()));
            }
            Some("content_block_start") => {
                let Some(block) = event.get("content_block") else { return };
                let item = match block.get("type").and_then(Value::as_str) {
                    Some("text") => Item::Text(String::new()),
                    Some("thinking") => Item::Thinking(String::new()),
                    Some("tool_use" | "server_tool_use") => Item::Tool(Tool {
                        id: string(block, "id"),
                        name: string(block, "name"),
                        ..Default::default()
                    }),
                    _ => return,
                };
                self.items.push(item);
                let at = self.items.len() - 1;
                if let Some((_, blocks)) = &mut self.streaming {
                    blocks.insert(index, at);
                }
            }
            Some("content_block_delta") => {
                let Some(at) = self.streaming.as_ref().and_then(|(_, blocks)| blocks.get(&index).copied()) else {
                    return;
                };
                let Some(delta) = event.get("delta") else { return };
                match (&mut self.items[at], delta.get("type").and_then(Value::as_str)) {
                    (Item::Text(text), Some("text_delta")) => text.push_str(&string(delta, "text")),
                    (Item::Thinking(text), Some("thinking_delta")) => text.push_str(&string(delta, "thinking")),
                    (Item::Tool(tool), Some("input_json_delta")) => tool.partial.push_str(&string(delta, "partial_json")),
                    _ => {}
                }
            }
            Some("content_block_stop") => {
                let at = self.streaming.as_ref().and_then(|(_, blocks)| blocks.get(&index).copied());
                if let Some(Item::Tool(tool)) = at.and_then(|at| self.items.get_mut(at))
                    && let Ok(input) = serde_json::from_str(&tool.partial)
                {
                    tool.input = input;
                }
            }
            Some("message_stop") => self.streaming = None,
            _ => {}
        }
    }

    /// A block of a whole message: shown unless it streamed; a tool's
    /// input completed either way.
    fn block(&mut self, block: &Value, streamed: bool) {
        match block.get("type").and_then(Value::as_str) {
            Some("tool_use" | "server_tool_use") => {
                let id = string(block, "id");
                let input = block.get("input").cloned().unwrap_or(Value::Null);
                if let Some(tool) = self.tool_mut(&id) {
                    tool.input = input;
                } else {
                    self.items.push(Item::Tool(Tool {
                        id,
                        name: string(block, "name"),
                        input,
                        ..Default::default()
                    }));
                }
            }
            Some("text") if !streamed => {
                let text = string(block, "text");
                if !text.is_empty() {
                    self.items.push(Item::Text(text));
                }
            }
            Some("thinking") if !streamed => {
                let text = string(block, "thinking");
                if !text.is_empty() {
                    self.items.push(Item::Thinking(text));
                }
            }
            _ => {}
        }
    }

    fn result(&mut self, block: &Value) {
        let id = string(block, "tool_use_id");
        let error = block.get("is_error").and_then(Value::as_bool).unwrap_or(false);
        let text = match block.get("content") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|part| match part.get("type").and_then(Value::as_str) {
                    Some("text") => part.get("text").and_then(Value::as_str).map(str::to_owned),
                    Some("image") => Some("[image]".into()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        if let Some(tool) = self.tool_mut(&id) {
            tool.result = Some(text);
            tool.error = error;
        }
    }

    fn tool_mut(&mut self, id: &str) -> Option<&mut Tool> {
        self.items.iter_mut().rev().find_map(|item| match item {
            Item::Tool(tool) if tool.id == id => Some(tool),
            _ => None,
        })
    }

    /// A saved conversation (`~/.claude/projects/…/<id>.jsonl`): its lines
    /// are messages as they were sent and received.
    pub fn load(text: &str) -> Self {
        let mut transcript = Self::default();
        for line in text.lines() {
            let Ok(entry) = serde_json::from_str::<Value>(line) else { continue };
            if entry.get("isSidechain").and_then(Value::as_bool) == Some(true)
                || entry.get("isMeta").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            match entry.get("type").and_then(Value::as_str) {
                Some("user") => {
                    let Some(message) = entry.get("message") else { continue };
                    match message.get("content") {
                        Some(Value::String(text)) => {
                            if let Some(text) = typed(text) {
                                transcript.said(text);
                            }
                        }
                        Some(Value::Array(parts)) => {
                            for part in parts {
                                match part.get("type").and_then(Value::as_str) {
                                    Some("tool_result") => transcript.result(part),
                                    Some("text") => {
                                        if let Some(text) = typed(&string(part, "text")) {
                                            transcript.said(text);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Some("assistant") => {
                    if let Some(message) = entry.get("message") {
                        for block in blocks(message) {
                            transcript.block(block, false);
                        }
                    }
                }
                Some("summary") => {}
                _ => {}
            }
        }
        transcript
    }
}

/// What a user line said, unless it's Claude Code's own (a command's
/// output, a reminder, an interruption).
fn typed(text: &str) -> Option<String> {
    let text = text.trim();
    let own = ["<command-", "<local-command", "<system-reminder", "[Request interrupted", "Caveat:"];
    (!text.is_empty() && !own.iter().any(|start| text.starts_with(start))).then(|| text.to_owned())
}

fn blocks(message: &Value) -> impl Iterator<Item = &Value> {
    message
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn string(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(event: Value) -> Value {
        json!({ "type": "stream_event", "event": event, "parent_tool_use_id": null })
    }

    #[test]
    fn streamed_text_and_a_tool_with_its_result() {
        let mut transcript = Transcript::default();
        for message in [
            event(json!({ "type": "message_start", "message": { "id": "m1" } })),
            event(json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } })),
            event(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Hel" } })),
            event(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "lo" } })),
            event(json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "t1", "name": "Bash", "input": {} } })),
            event(json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"command\":" } })),
            event(json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "\"ls\"}" } })),
            event(json!({ "type": "content_block_stop", "index": 1 })),
            json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "id": "m1", "content": [
                { "type": "text", "text": "Hello" },
                { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "ls" } }
            ] } }),
            event(json!({ "type": "message_stop" })),
            json!({ "type": "user", "parent_tool_use_id": null, "message": { "content": [
                { "type": "tool_result", "tool_use_id": "t1", "content": [{ "type": "text", "text": "a.txt" }] }
            ] } }),
        ] {
            transcript.take(&message);
        }
        assert_eq!(transcript.items.len(), 2, "{:?}", transcript.items);
        assert_eq!(transcript.items[0], Item::Text("Hello".into()));
        let Item::Tool(tool) = &transcript.items[1] else { panic!() };
        assert_eq!(tool.summary(), "ls");
        assert_eq!(tool.result.as_deref(), Some("a.txt"));
    }

    #[test]
    fn a_subagents_messages_are_left_out() {
        let mut transcript = Transcript::default();
        transcript.take(&json!({ "type": "assistant", "parent_tool_use_id": "t9", "message": { "id": "x", "content": [{ "type": "text", "text": "inner" }] } }));
        assert!(transcript.items.is_empty());
    }

    #[test]
    fn a_saved_conversation_loads_without_claude_codes_own_lines() {
        let lines = [
            json!({ "type": "user", "message": { "role": "user", "content": "fix the bug" } }),
            json!({ "type": "user", "isMeta": true, "message": { "role": "user", "content": "meta" } }),
            json!({ "type": "user", "message": { "role": "user", "content": "<command-name>/clear</command-name>" } }),
            json!({ "type": "assistant", "message": { "id": "a", "content": [{ "type": "text", "text": "Done." }] } }),
        ]
        .map(|line| line.to_string())
        .join("\n");
        let transcript = Transcript::load(&lines);
        assert_eq!(transcript.items, [Item::User("fix the bug".into()), Item::Text("Done.".into())]);
    }
}
