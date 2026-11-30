//! What's said to the Copilot language server and what it answers, as
//! plain functions from and to JSON. Its methods are LSP's (documents,
//! `textDocument/inlineCompletion`, `workspace/executeCommand`) and its own
//! (`signIn`, `checkStatus`, `conversation/*`, `didChangeStatus`). Servers of
//! different ages answer sign-in in different shapes; both are read here.
use bedtime_code::lsp::{Position, ProtocolRange};
use serde_json::{Value, json};

/// The editor and plugin the server is told about (it reports them with
/// its telemetry, and GitHub may require them).
pub const EDITOR: &str = "bEd";
pub const PLUGIN: &str = "bedtime-copilot";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `initialize`'s parameters.
pub fn initialize(process_id: u32, root: Option<&str>, root_name: &str) -> Value {
    let folders = match root {
        Some(uri) => json!([{ "uri": uri, "name": root_name }]),
        None => Value::Null,
    };
    json!({
        "processId": process_id,
        "clientInfo": { "name": EDITOR, "version": VERSION },
        "rootUri": root,
        "workspaceFolders": folders,
        "capabilities": {
            "workspace": { "workspaceFolders": true, "configuration": true },
            "window": { "showDocument": { "support": true }, "workDoneProgress": true },
            "textDocument": {
                "synchronization": { "dynamicRegistration": false },
                "inlineCompletion": { "dynamicRegistration": false },
            },
        },
        "initializationOptions": {
            "editorInfo": { "name": EDITOR, "version": VERSION },
            "editorPluginInfo": { "name": PLUGIN, "version": VERSION },
        },
    })
}

/// `workspace/didChangeConfiguration`'s parameters: no proxy of our own,
/// github.com, and telemetry as the server's default.
///
/// And where custom instructions are: the server's own list also searches
/// the whole workspace for nested `AGENTS.md`, `CLAUDE.md` and
/// `CLAUDE.local.md` (globs without .gitignore) on every turn, before it
/// writes the prompt, and only then leaves them out (they're off unless
/// asked for). In a large project that walk was most of each reply's wait:
/// 6–10 s of 11–14 in a Kotlin Multiplatform build with its build output,
/// 0.2 s without (tests/automation's copilot timing). Given locations, the
/// server uses those instead: the same files, at the workspace's top.
pub fn configuration() -> Value {
    json!({
        "settings": {
            "http": { "proxy": null, "proxyStrictSSL": true },
            "github-enterprise": { "uri": null },
            "telemetry": { "telemetryLevel": "all" },
            "github": { "copilot": { "instructionFileLocations": instruction_locations() } },
        }
    })
}

/// The custom instruction files Copilot reads, where they are: its own
/// defaults without the nested (`**/`) ones.
fn instruction_locations() -> Value {
    let location = |path: &str, source: &str| json!({ "type": "location", "path": path, "source": source });
    json!([
        location(".github/copilot-instructions.md", "copilotInstructions"),
        location(".github/git-commit-instructions.md", "gitCommitInstructions"),
        location("AGENTS.md", "agentsMdInstructions"),
        location("CLAUDE.md", "claudeMdInstructions"),
        location("CLAUDE.local.md", "claudeMdInstructions"),
        location(".github/instructions", "customInstructionFiles"),
    ])
}

pub fn did_open(uri: &str, language: &str, version: i64, text: &str) -> Value {
    json!({
        "textDocument": { "uri": uri, "languageId": language, "version": version, "text": text }
    })
}

/// The whole text again: simplest, and what LSP allows any server.
pub fn did_change(uri: &str, version: i64, text: &str) -> Value {
    json!({
        "textDocument": { "uri": uri, "version": version },
        "contentChanges": [{ "text": text }],
    })
}

pub fn did_close(uri: &str) -> Value {
    json!({ "textDocument": { "uri": uri } })
}

/// The document being edited now (`textDocument/didFocus`).
pub fn did_focus(uri: &str) -> Value {
    json!({ "textDocument": { "uri": uri } })
}

/// `textDocument/inlineCompletion`: automatic while typing, invoked when
/// cycling (the server then offers more than one).
pub fn inline_completion(
    uri: &str,
    version: i64,
    position: Position,
    invoked: bool,
    tab_size: usize,
    insert_spaces: bool,
) -> Value {
    json!({
        "textDocument": { "uri": uri, "version": version },
        "position": position,
        "context": { "triggerKind": if invoked { 1 } else { 2 } },
        "formattingOptions": { "tabSize": tab_size, "insertSpaces": insert_spaces },
    })
}

/// One suggestion: text to put in `range` (or at the caret, without one).
#[derive(Clone, Debug, PartialEq)]
pub struct InlineItem {
    pub insert_text: String,
    pub range: Option<ProtocolRange>,
    /// Run when it's accepted: how the server learns it was.
    pub command: Option<Value>,
    /// As the server sent it, for `didShowCompletion` and the like.
    pub raw: Value,
}

/// The suggestions in an `inlineCompletion` answer (a list, or a list in
/// `items`). Snippet-format text is taken as plain.
pub fn inline_items(result: &Value) -> Vec<InlineItem> {
    let items = result
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| result.as_array());
    items
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let insert_text = match item.get("insertText")? {
                Value::String(text) => text.clone(),
                // A StringValue (snippet).
                other => other.get("value")?.as_str()?.to_owned(),
            };
            Some(InlineItem {
                insert_text,
                range: item
                    .get("range")
                    .and_then(|range| serde_json::from_value(range.clone()).ok()),
                command: item.get("command").filter(|c| c.is_object()).cloned(),
                raw: item.clone(),
            })
        })
        .collect()
}

pub fn did_show(item: &InlineItem) -> Value {
    json!({ "item": item.raw })
}

/// Part of it was accepted (a word with Ctrl+Right): `length` in UTF-16
/// units, as the server counts.
pub fn did_partial_accept(item: &InlineItem, length: usize) -> Value {
    json!({ "item": item.raw, "acceptedLength": length })
}

/// `workspace/executeCommand` for a command the server gave.
pub fn execute(command: &Value) -> Value {
    json!({
        "command": command.get("command").cloned().unwrap_or(Value::Null),
        "arguments": command.get("arguments").cloned().unwrap_or_else(|| json!([])),
    })
}

/// What starting to sign in says.
#[derive(Clone, Debug, PartialEq)]
pub enum SignIn {
    AlreadySignedIn { user: String },
    /// GitHub's device flow: enter `user_code` at `verification_uri`. Then
    /// either run `command` (newer servers: it finishes when you have), or
    /// ask `signInConfirm` (older ones).
    DeviceFlow {
        user_code: String,
        verification_uri: String,
        command: Option<Value>,
    },
    Failed(String),
}

/// `signIn`'s or `signInInitiate`'s answer.
pub fn sign_in(result: &Value) -> SignIn {
    let text = |key: &str| result.get(key).and_then(Value::as_str).map(str::to_owned);
    if let (Some(user_code), Some(verification_uri)) = (text("userCode"), text("verificationUri")) {
        return SignIn::DeviceFlow {
            user_code,
            verification_uri,
            command: result.get("command").filter(|c| c.is_object()).cloned(),
        };
    }
    match text("status").as_deref() {
        Some("AlreadySignedIn" | "OK") => SignIn::AlreadySignedIn {
            user: text("user").unwrap_or_default(),
        },
        Some(other) => SignIn::Failed(format!("Signing in: {other}")),
        None => SignIn::Failed("The server didn't start signing in".into()),
    }
}

/// Whether there's a GitHub account, from `checkStatus`, `signInConfirm`,
/// the device flow's command or `signOut`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Auth {
    SignedIn { user: String },
    NotSignedIn,
    /// Signed in, but the account has no Copilot.
    NotAuthorized { user: String },
    Unknown(String),
}

pub fn auth(result: &Value) -> Auth {
    let user = result
        .get("user")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    match result.get("status").and_then(Value::as_str) {
        Some("OK" | "AlreadySignedIn" | "MaybeOk") => Auth::SignedIn { user },
        Some("NotSignedIn") => Auth::NotSignedIn,
        Some("NotAuthorized") => Auth::NotAuthorized { user },
        Some(other) => Auth::Unknown(other.to_owned()),
        None if !user.is_empty() => Auth::SignedIn { user },
        None => Auth::Unknown("no status".into()),
    }
}

/// What the server says about itself (`didChangeStatus`, or the older
/// `statusNotification`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Health {
    pub kind: HealthKind,
    pub message: String,
    pub busy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthKind {
    Normal,
    Warning,
    Error,
    /// Not working here (signed out, or this file is excluded).
    Inactive,
}

pub fn health(params: &Value) -> Health {
    let kind = params
        .get("kind")
        .or_else(|| params.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("Normal");
    Health {
        kind: match kind {
            "Error" => HealthKind::Error,
            "Warning" => HealthKind::Warning,
            "Inactive" => HealthKind::Inactive,
            _ => HealthKind::Normal,
        },
        message: params
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        busy: params.get("busy").and_then(Value::as_bool).unwrap_or(kind == "InProgress"),
    }
}

/// The LSP language id for one of bEd's languages; plain text without one.
pub fn language_id(language: Option<&str>) -> &'static str {
    match language {
        None => "plaintext",
        Some("c-sharp") => "csharp",
        Some("tsx") => "typescriptreact",
        Some("bash") => "shellscript",
        Some("make") => "makefile",
        Some("hcl") => "terraform",
        Some("wesl") => "wgsl",
        Some(other) => bedtime_code::syntax::LANGUAGES
            .iter()
            .copied()
            .find(|known| *known == other)
            .unwrap_or("plaintext"),
    }
}

/// What a server asks of us, answered: nothing we act on, but answered all
/// the same so it doesn't wait. `workspace/configuration` gets one empty
/// value per item asked.
pub fn answer_request(method: &str, params: &Value) -> Value {
    match method {
        "workspace/configuration" => {
            let count = params
                .get("items")
                .and_then(Value::as_array)
                .map_or(1, Vec::len);
            Value::Array(vec![Value::Null; count])
        }
        "window/showDocument" => json!({ "success": false }),
        "window/showMessageRequest" => Value::Null,
        "workspace/workspaceFolders" => Value::Null,
        // conversation/context and the like: nothing to add.
        _ => Value::Null,
    }
}

// --- Chat ---

/// A chat message to send: what's asked, about what, and how.
#[derive(Clone, Debug, Default)]
pub struct ChatRequest<'a> {
    /// The progress token its reply streams in against.
    pub token: &'a str,
    /// The message: text, or text and images (`chat_message`).
    pub message: Value,
    /// The file being edited and its selection (`chat_document`).
    pub document: Option<Value>,
    pub root: Option<&'a str>,
    pub model: Option<&'a str>,
    /// How hard the model thinks ("low", "high"…), where it can be told.
    pub effort: Option<&'a str>,
    /// Files and folders added as context (`file_reference`…).
    pub references: Vec<Value>,
    /// Agent mode: Copilot may use tools (read, edit and create files),
    /// asking before each (`conversation/invokeClientToolConfirmation`).
    pub agent: bool,
}

/// What a create and a turn share.
fn with_request(params: &mut Value, request: &ChatRequest<'_>) {
    if let Some(document) = &request.document {
        params["textDocument"] = document.clone();
    }
    if let Some(root) = request.root {
        params["workspaceFolder"] = json!(root);
    }
    if let Some(model) = request.model {
        let mut info = json!({ "id": model });
        if let Some(effort) = request.effort {
            info["reasoningEffort"] = json!(effort);
        }
        // Newer servers require `modelInfo.id`; older ones read `model`.
        params["modelInfo"] = info;
        params["model"] = json!(model);
    }
    if !request.references.is_empty() {
        params["references"] = json!(request.references);
    }
    params["chatMode"] = json!(if request.agent { "Agent" } else { "Ask" });
    if request.agent {
        params["needToolCallConfirmation"] = json!(true);
    }
}

/// `conversation/create`: a new conversation whose first turn is the
/// request's message.
pub fn conversation_create(request: &ChatRequest<'_>) -> Value {
    let mut params = json!({
        "workDoneToken": request.token,
        "turns": [{ "request": request.message }],
        "capabilities": { "skills": [], "allSkills": false },
        "source": "panel",
    });
    with_request(&mut params, request);
    params
}

/// `conversation/turn`: the next message in conversation `id`.
pub fn conversation_turn(id: &str, request: &ChatRequest<'_>) -> Value {
    let mut params = json!({
        "conversationId": id,
        "workDoneToken": request.token,
        "message": request.message,
        "source": "panel",
    });
    with_request(&mut params, request);
    params
}

/// A message: `text` alone, or with images (data URLs, `data:image/png;…`).
pub fn chat_message(text: &str, images: &[String]) -> Value {
    if images.is_empty() {
        return json!(text);
    }
    let mut parts = vec![json!({ "type": "text", "text": text })];
    parts.extend(
        images
            .iter()
            .map(|url| json!({ "type": "image_url", "imageUrl": { "url": url } })),
    );
    Value::Array(parts)
}

/// A file added as context.
pub fn file_reference(uri: &str) -> Value {
    json!({ "type": "file", "uri": uri })
}

/// A folder added as context.
pub fn directory_reference(uri: &str) -> Value {
    json!({ "type": "directory", "uri": uri })
}

/// A model Copilot Chat can use, from `copilot/models`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatModel {
    pub id: String,
    pub name: String,
    /// The one the server picks when you haven't.
    pub default: bool,
    /// How hard it can be told to think ("low", "medium", "high"…); empty
    /// when it can't.
    pub efforts: Vec<String>,
    /// It reads images.
    pub vision: bool,
}

/// `copilot/models`' answer: the models for the chat panel that this
/// account may use (a policy that isn't "enabled" needs turning on at
/// GitHub first), default first.
pub fn chat_models(value: &Value) -> Vec<ChatModel> {
    let mut models: Vec<ChatModel> = value
        .as_array()
        .into_iter()
        .flatten()
        .filter(|model| {
            model["scopes"]
                .as_array()
                .is_some_and(|scopes| scopes.iter().any(|scope| scope == "chat-panel"))
                && model["modelPolicy"]["state"]
                    .as_str()
                    .is_none_or(|state| state == "enabled")
        })
        .filter_map(|model| {
            let id = model["id"].as_str()?.to_owned();
            let supports = &model["capabilities"]["supports"];
            Some(ChatModel {
                name: model["modelName"].as_str().unwrap_or(&id).to_owned(),
                default: model["isChatDefault"].as_bool().unwrap_or(false),
                efforts: supports["reasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|effort| effort.as_str().map(str::to_owned))
                    .collect(),
                vision: supports["vision"].as_bool().unwrap_or(false),
                id,
            })
        })
        .collect();
    models.sort_by_key(|model| !model.default);
    models
}

/// The file and selection a chat message is about.
pub fn chat_document(uri: &str, version: i64, selection: Option<ProtocolRange>) -> Value {
    let mut document = json!({ "uri": uri, "version": version });
    if let Some(selection) = selection {
        document["selection"] = json!(selection);
    }
    document
}

/// A tool Copilot's using (Agent mode), as a report has it: updated by
/// its id as it runs and finishes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolStep {
    pub id: String,
    pub name: String,
    /// "running", "completed", "error", "cancelled"…
    pub status: String,
    /// What it's doing, in Markdown ("Created [hello.txt](…)").
    pub message: String,
}

/// The tool steps in a report.
pub fn tool_steps(value: &Value) -> Vec<ToolStep> {
    value
        .get("editAgentRounds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|round| round.get("toolCalls").and_then(Value::as_array))
        .flatten()
        .filter_map(|call| {
            let text = |key: &str| call.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            let id = call.get("id").and_then(Value::as_str)?.to_owned();
            let message = [text("progressMessage"), text("name")]
                .into_iter()
                .find(|m| !m.is_empty())
                .unwrap_or_default();
            Some(ToolStep { id, name: text("name"), status: text("status"), message })
        })
        .collect()
}

/// What the model thought, where a report shows it.
pub fn thinking(value: &Value) -> String {
    match value.get("thinking").and_then(|t| t.get("text")) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts.iter().filter_map(Value::as_str).collect(),
        _ => String::new(),
    }
}

/// A piece of a reply, from `$/progress` for a chat's token.
#[derive(Clone, Debug, PartialEq)]
pub enum ChatProgress {
    /// More of the reply.
    Reply(String),
    /// The turn ended; with a reason when it failed.
    End { error: Option<String> },
    /// The conversation's id (in `begin`).
    Begin { conversation: Option<String> },
    Other,
}

pub fn chat_progress(value: &Value) -> ChatProgress {
    match value.get("kind").and_then(Value::as_str) {
        Some("begin") => ChatProgress::Begin {
            conversation: value
                .get("conversationId")
                .and_then(Value::as_str)
                .map(str::to_owned),
        },
        Some("end") => ChatProgress::End {
            error: value
                .get("error")
                .and_then(|error| error.get("message").or(Some(error)))
                .and_then(|message| message.as_str().map(str::to_owned)),
        },
        // Older servers send the next piece as `reply`; newer ones (agent
        // rounds) in `editAgentRounds[].reply`.
        Some("report") => {
            let mut more = value
                .get("reply")
                .and_then(Value::as_str)
                .map(str::to_owned);
            for round in value
                .get("editAgentRounds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(reply) = round.get("reply").and_then(Value::as_str) {
                    more.get_or_insert_default().push_str(reply);
                }
            }
            match more {
                Some(more) if !more.is_empty() => ChatProgress::Reply(more),
                _ => ChatProgress::Other,
            }
        }
        _ => ChatProgress::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instruction_locations_leave_out_the_nested_workspace_wide_searches() {
        let settings = configuration();
        let locations = settings["settings"]["github"]["copilot"]["instructionFileLocations"]
            .as_array()
            .unwrap()
            .clone();
        assert!(locations.iter().any(|l| l["path"] == "AGENTS.md" && l["source"] == "agentsMdInstructions"));
        assert!(locations.iter().any(|l| l["path"] == ".github/instructions" && l["source"] == "customInstructionFiles"));
        assert!(
            locations.iter().all(|l| !l["path"].as_str().unwrap().contains("**")
                && !l["source"].as_str().unwrap().starts_with("nested")),
            "no `**/AGENTS.md`-like walk of the whole workspace"
        );
    }

    #[test]
    fn initialize_names_the_editor_and_plugin() {
        let params = initialize(42, Some("file:///C:/work"), "work");
        assert_eq!(params["processId"], 42);
        assert_eq!(params["initializationOptions"]["editorInfo"]["name"], "bEd");
        assert_eq!(params["initializationOptions"]["editorPluginInfo"]["name"], "bedtime-copilot");
        assert_eq!(params["workspaceFolders"][0]["uri"], "file:///C:/work");
        assert!(initialize(1, None, "")["workspaceFolders"].is_null());
        assert!(configuration()["settings"]["http"].is_object());
    }

    #[test]
    fn documents_open_change_close_and_focus() {
        let open = did_open("file:///a.rs", "rust", 1, "fn main() {}");
        assert_eq!(open["textDocument"]["languageId"], "rust");
        assert_eq!(open["textDocument"]["version"], 1);
        let change = did_change("file:///a.rs", 2, "fn main() { }");
        assert_eq!(change["contentChanges"][0]["text"], "fn main() { }");
        assert_eq!(change["textDocument"]["version"], 2);
        assert_eq!(did_close("file:///a.rs")["textDocument"]["uri"], "file:///a.rs");
        assert_eq!(did_focus("file:///a.rs")["textDocument"]["uri"], "file:///a.rs");
    }

    #[test]
    fn inline_completion_asks_at_a_position_and_reads_items() {
        let asked = inline_completion(
            "file:///a.rs",
            3,
            Position { line: 1, character: 4 },
            false,
            4,
            true,
        );
        assert_eq!(asked["position"]["line"], 1);
        assert_eq!(asked["context"]["triggerKind"], 2, "automatic");
        assert_eq!(asked["formattingOptions"]["insertSpaces"], true);
        let answer = json!({"items": [
            {"insertText": "let x = 1;", "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 4}},
             "command": {"title": "Accept", "command": "github.copilot.didAcceptCompletionItem", "arguments": ["id-1"]}},
            {"insertText": {"kind": "snippet", "value": "let y"}},
            {"nothing": true},
        ]});
        let items = inline_items(&answer);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].insert_text, "let x = 1;");
        assert_eq!(items[0].range.unwrap().end.character, 4);
        assert_eq!(items[1].insert_text, "let y");
        assert_eq!(inline_items(&json!([{"insertText": "a"}])).len(), 1, "a bare list");
        let run = execute(items[0].command.as_ref().unwrap());
        assert_eq!(run["command"], "github.copilot.didAcceptCompletionItem");
        assert_eq!(run["arguments"][0], "id-1");
        assert_eq!(did_show(&items[0])["item"]["insertText"], "let x = 1;");
        assert_eq!(did_partial_accept(&items[0], 3)["acceptedLength"], 3);
    }

    #[test]
    fn sign_in_reads_both_server_shapes() {
        // Newer: `signIn`, with a command that finishes the flow.
        let newer = json!({"userCode": "ABCD-1234", "verificationUri": "https://github.com/login/device",
            "command": {"command": "github.copilot.finishDeviceFlow", "arguments": [], "title": "Sign in"}});
        assert!(matches!(sign_in(&newer), SignIn::DeviceFlow { command: Some(_), ref user_code, .. } if user_code == "ABCD-1234"));
        // Older: `signInInitiate`, confirmed with `signInConfirm`.
        let older = json!({"status": "PromptUserDeviceFlow", "userCode": "WXYZ-9876",
            "verificationUri": "https://github.com/login/device", "expiresIn": 899, "interval": 5});
        assert!(matches!(sign_in(&older), SignIn::DeviceFlow { command: None, .. }));
        assert_eq!(
            sign_in(&json!({"status": "AlreadySignedIn", "user": "octocat"})),
            SignIn::AlreadySignedIn { user: "octocat".into() }
        );
        assert!(matches!(sign_in(&json!({})), SignIn::Failed(_)));

        assert_eq!(auth(&json!({"status": "OK", "user": "octocat"})), Auth::SignedIn { user: "octocat".into() });
        assert_eq!(auth(&json!({"status": "NotSignedIn"})), Auth::NotSignedIn);
        assert_eq!(auth(&json!({"status": "NotAuthorized", "user": "o"})), Auth::NotAuthorized { user: "o".into() });
    }

    #[test]
    fn status_and_requests() {
        let h = health(&json!({"kind": "Error", "message": "offline"}));
        assert_eq!((h.kind, h.message.as_str()), (HealthKind::Error, "offline"));
        assert!(health(&json!({"status": "InProgress"})).busy, "the older shape");
        assert_eq!(
            answer_request("workspace/configuration", &json!({"items": [{}, {}]})),
            json!([null, null])
        );
        assert_eq!(language_id(Some("rust")), "rust");
        assert_eq!(language_id(Some("tsx")), "typescriptreact");
        assert_eq!(language_id(None), "plaintext");
    }

    #[test]
    fn chat_messages_and_progress() {
        let create = conversation_create(&ChatRequest {
            token: "t1",
            message: chat_message("Explain", &[]),
            document: Some(chat_document("file:///a.rs", 2, None)),
            root: Some("file:///w"),
            ..Default::default()
        });
        assert_eq!(create["chatMode"], "Ask");
        assert_eq!(create["turns"][0]["request"], "Explain");
        assert_eq!(create["workDoneToken"], "t1");
        assert_eq!(create["textDocument"]["uri"], "file:///a.rs");
        let turn = conversation_turn(
            "c1",
            &ChatRequest {
                token: "t2",
                message: chat_message("More", &["data:image/png;base64,AA==".into()]),
                model: Some("m"),
                effort: Some("high"),
                references: vec![file_reference("file:///b.rs")],
                agent: true,
                ..Default::default()
            },
        );
        assert_eq!(turn["message"][1]["imageUrl"]["url"], "data:image/png;base64,AA==");
        assert_eq!(turn["modelInfo"]["reasoningEffort"], "high");
        assert_eq!(turn["references"][0]["uri"], "file:///b.rs");
        assert_eq!(turn["chatMode"], "Agent");
        assert_eq!(turn["needToolCallConfirmation"], true);
        assert_eq!(turn["conversationId"], "c1");
        assert_eq!(turn["modelInfo"]["id"], "m");
        assert_eq!(chat_progress(&json!({"kind": "report", "reply": "Hi"})), ChatProgress::Reply("Hi".into()));
        assert_eq!(
            chat_progress(&json!({"kind": "report", "editAgentRounds": [{"roundId": 1, "reply": "BAN"}]})),
            ChatProgress::Reply("BAN".into())
        );
        assert_eq!(
            chat_progress(&json!({"kind": "report", "editAgentRounds": [{"roundId": 1, "reply": ""}]})),
            ChatProgress::Other
        );
        assert_eq!(chat_progress(&json!({"kind": "end"})), ChatProgress::End { error: None });
        assert_eq!(
            chat_progress(&json!({"kind": "end", "error": {"message": "quota"}})),
            ChatProgress::End { error: Some("quota".into()) }
        );
        assert_eq!(
            chat_progress(&json!({"kind": "begin", "conversationId": "c9"})),
            ChatProgress::Begin { conversation: Some("c9".into()) }
        );
    }
}

#[cfg(test)]
mod agent_tests {
    use super::*;

    #[test]
    fn tool_steps_and_thinking_come_from_reports() {
        let report = json!({"kind": "report", "editAgentRounds": [{"roundId": 1, "reply": "", "toolCalls": [
            {"id": "c1", "name": "create_file", "status": "completed", "progressMessage": "Created [hello.txt](file:///x)"}
        ]}], "thinking": {"text": ["Let me ", "think"]}});
        assert_eq!(
            tool_steps(&report),
            [ToolStep { id: "c1".into(), name: "create_file".into(), status: "completed".into(), message: "Created [hello.txt](file:///x)".into() }]
        );
        assert_eq!(thinking(&report), "Let me think");
        assert!(tool_steps(&json!({"kind": "report", "reply": "x"})).is_empty());
    }
}
