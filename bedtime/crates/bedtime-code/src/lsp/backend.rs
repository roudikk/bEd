use crate::editor::{Diagnostic, DiagnosticSeverity};
use crate::lsp::{
    transport::{self, Transport},
    *,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::Write,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const COMMAND_BYTES: usize = 32 * 1024 * 1024;
const MAX_DOCUMENTS: usize = 128;
/// How long after an edit a document's problems are asked for (typing
/// settles first), the other open documents', and after a refusal.
const PULL_AFTER_EDIT: Duration = Duration::from_millis(300);
/// Inlay hints are asked for once typing settles a little longer.
const HINTS_AFTER_EDIT: Duration = Duration::from_millis(450);
const PULL_OTHERS_AFTER: Duration = Duration::from_secs(2);
const PULL_RETRY_AFTER: Duration = Duration::from_secs(1);
const MAX_REQUESTS: usize = 128;

enum Command {
    LanguageQuery {
        origin: RequestOrigin,
        query: LanguageQuery,
    },
    Cancel {
        panel: u64,
        kind: QueryKind,
    },
    Update(DocumentUpdate),
    Close(DocumentKey),
    Saved {
        document: DocumentKey,
        text: TextBuffer,
    },
    Definition {
        origin: RequestOrigin,
        byte: usize,
    },
    Ask {
        origin: RequestOrigin,
        ask: Ask,
    },
}
struct Admitted {
    command: Option<Command>,
    bytes: usize,
    budget: Arc<AtomicUsize>,
}
impl Drop for Admitted {
    fn drop(&mut self) {
        self.budget.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

/// Nonblocking host handle. Dropping it requests retirement; no Drop waits.
pub struct ServerHandle {
    sender: mpsc::SyncSender<Admitted>,
    receiver: Mutex<mpsc::Receiver<Event>>,
    wake: Mutex<transport::Wake>,
    budget: Arc<AtomicUsize>,
    status: Arc<Mutex<ServerStatus>>,
    activity: Arc<Mutex<Arc<ServerActivity>>>,
}
/// The worker's side of the results queue: each result wakes the app, so
/// it's drawn now (not at the caret's next blink). A full queue waits for the
/// app to take some rather than failing the server.
pub(crate) struct Events {
    sender: mpsc::SyncSender<Event>,
    waker: bedtime_ui::UiWaker,
}

impl Events {
    fn send(&self, event: Event) -> Result<(), String> {
        let result = match self.sender.try_send(event) {
            Ok(()) => Ok(()),
            Err(mpsc::TrySendError::Full(event)) => {
                self.waker.wake();
                self.sender
                    .send(event)
                    .map_err(|_| "Language server result queue is closed".to_owned())
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                Err("Language server result queue is closed".to_owned())
            }
        };
        self.waker.wake();
        result
    }
}

pub struct ServerWorker {
    launch: Launch,
    commands: mpsc::Receiver<Admitted>,
    events: Events,
    wake: transport::Wake,
    status: Arc<Mutex<ServerStatus>>,
    activity: Arc<Mutex<Arc<ServerActivity>>>,
}
impl ServerHandle {
    /// Prepares channels only. The managed worker performs launch and all I/O.
    pub fn prepare(
        launch: Launch,
        waker: bedtime_ui::UiWaker,
    ) -> Result<(Self, ServerWorker), String> {
        launch.config.validate()?;
        let (sender, commands) = mpsc::sync_channel(64);
        let (events, receiver) = mpsc::sync_channel(256);
        let (wake, worker_wake) = transport::wake_pair().map_err(|e| e.to_string())?;
        let status = Arc::new(Mutex::new(ServerStatus::Starting));
        let activity = Arc::new(Mutex::new(Arc::new(ServerActivity::default())));
        let budget = Arc::new(AtomicUsize::new(0));
        Ok((
            Self {
                sender,
                receiver: Mutex::new(receiver),
                wake: Mutex::new(wake),
                budget,
                status: status.clone(),
                activity: activity.clone(),
            },
            ServerWorker {
                launch,
                commands,
                events: Events {
                    sender: events,
                    waker,
                },
                wake: worker_wake,
                status,
                activity,
            },
        ))
    }
    fn admit(&self, command: Command, bytes: usize) -> Result<(), String> {
        if matches!(
            self.status(),
            ServerStatus::Failed(_) | ServerStatus::Stopped
        ) {
            return Err("Language server is stopped".into());
        }
        self.budget
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(bytes).filter(|n| *n <= COMMAND_BYTES)
            })
            .map_err(|_| "Language server command backlog exceeds 32 MiB")?;
        let admitted = Admitted {
            command: Some(command),
            bytes,
            budget: self.budget.clone(),
        };
        self.sender.try_send(admitted).map_err(|e| match e {
            mpsc::TrySendError::Full(_) => "Language server command queue is full",
            mpsc::TrySendError::Disconnected(_) => "Language server worker has stopped",
        })?;
        // A full wake pipe already guarantees readiness; the queue owns commands.
        let _ = self.wake.lock().unwrap().write(&[1]);
        Ok(()) // Admission succeeded; the finite poll also observes a lost wake.
    }
    pub fn update(&self, update: DocumentUpdate) -> Result<(), String> {
        let bytes =
            update
                .text
                .len()
                .saturating_add(update.changes.as_ref().map_or(0, |(_, edits)| {
                    edits.iter().map(|e| e.replacement().len()).sum()
                }));
        self.admit(Command::Update(update), bytes)
    }
    pub fn close(&self, document: DocumentKey) -> Result<(), String> {
        self.admit(Command::Close(document), 0)
    }
    pub fn saved(&self, document: DocumentKey, text: TextBuffer) -> Result<(), String> {
        let bytes = text.len();
        self.admit(Command::Saved { document, text }, bytes)
    }
    pub fn definition(&self, origin: RequestOrigin, byte: usize) -> Result<(), String> {
        self.admit(Command::Definition { origin, byte }, 0)
    }
    /// Code actions, rename, references, formatting: answered with
    /// `Event::Answer`.
    pub fn ask(&self, origin: RequestOrigin, ask: Ask) -> Result<(), String> {
        self.admit(Command::Ask { origin, ask }, 0)
    }
    pub fn query(&self, origin: RequestOrigin, query: LanguageQuery) -> Result<(), String> {
        let bytes = match &query {
            LanguageQuery::Resolve { item, .. } => item.bytes,
            _ => 0,
        };
        self.admit(Command::LanguageQuery { origin, query }, bytes)
    }
    pub fn cancel_query(&self, panel: u64, kind: QueryKind) -> Result<(), String> {
        self.admit(Command::Cancel { panel, kind }, 0)
    }
    pub fn status(&self) -> ServerStatus {
        self.status.lock().unwrap().clone()
    }
    /// Latest coalesced observations; progress/log floods cannot fill the
    /// lossless diagnostics/definition queue. Cloning shares the snapshot.
    pub fn activity(&self) -> Arc<ServerActivity> {
        self.activity.lock().unwrap().clone()
    }
    pub fn try_recv(&self) -> Result<Event, mpsc::TryRecvError> {
        self.receiver.lock().unwrap().try_recv()
    }
}
#[derive(Default)]
struct Capabilities {
    encoding: Encoding,
    open_close: bool,
    change: u64,
    save: bool,
    include_text: bool,
    definition: bool,
    hover: bool,
    completion: bool,
    resolve: bool,
    signature_help: bool,
    code_action: bool,
    code_action_resolve: bool,
    rename: bool,
    references: bool,
    implementation: bool,
    type_definition: bool,
    /// `textDocument/prepareCallHierarchy` and the calls.
    call_hierarchy: bool,
    /// `textDocument/prepareTypeHierarchy` and the types.
    type_hierarchy: bool,
    workspace_symbols: bool,
    formatting: bool,
    /// `textDocument/diagnostic`: the server's problems are asked for, not
    /// (or not only) sent. kotlin-lsp barely sends them unasked.
    pull_diagnostics: bool,
    /// `textDocument/inlayHint`.
    inlay_hints: bool,
    /// `textDocument/codeLens`, and whether lenses come without their
    /// titles until resolved.
    code_lens: bool,
    code_lens_resolve: bool,
}
struct SyncedDocument {
    update: DocumentUpdate,
    version: i32,
    opened: bool,
    saved: Option<TextBuffer>,
    /// The server's latest diagnostics, as sent: code actions take the ones
    /// at their range as context.
    diagnostics: Vec<Value>,
}
enum Pending {
    Initialize,
    Definition(RequestOrigin),
    /// A definition in a library, waiting for its text.
    LibrarySource {
        origin: RequestOrigin,
        locations: Vec<Location>,
        path: std::path::PathBuf,
    },
    LanguageQuery {
        origin: RequestOrigin,
        kind: QueryKind,
        byte: usize,
        item: Option<Value>,
        /// The text it's about: positions in the answer are in it.
        source: TextBuffer,
    },
    Ask {
        origin: RequestOrigin,
        kind: AskKind,
    },
    /// A document's problems, asked of a server that answers them on
    /// request, at this version.
    PullDiagnostics {
        key: DocumentKey,
        version: i32,
    },
    /// A document's inlay hints, for this version.
    InlayHints {
        key: DocumentKey,
        version: i32,
    },
    /// A document's code lenses, for this version.
    CodeLens {
        key: DocumentKey,
        version: i32,
    },
    /// One lens filled in (its title), at `byte`.
    ResolveLens {
        key: DocumentKey,
        version: i32,
        byte: usize,
    },
    Shutdown,
}
struct Request {
    kind: Pending,
    deadline: Instant,
}
struct Runtime {
    io: Transport,
    capabilities: Capabilities,
    ready: bool,
    documents: HashMap<DocumentKey, SyncedDocument>,
    requests: HashMap<i32, Request>,
    next_request: i32,
    next_version: i32,
    shutdown_answered: bool,
    activity: crate::lsp::activity::Activity,
    stderr_revision: u64,
    /// When the server's log was last copied out (`publish_activity`).
    stderr_copied: Option<Instant>,
    observed_at: Instant,
    /// Documents whose problems are to be asked for, and when: shortly after
    /// an edit (typing settles), later for the others (they can depend on it).
    pulls: HashMap<DocumentKey, Instant>,
    /// Documents whose inlay hints are to be asked for, and when.
    hint_pulls: HashMap<DocumentKey, Instant>,
    /// Each document's code lenses so far: their version, and the counts
    /// (byte, title) shown.
    lenses: HashMap<DocumentKey, (i32, Vec<(usize, String)>)>,
}
impl ServerWorker {
    pub fn run(self, cancelled: impl Fn() -> bool) {
        let status = self.status.clone();
        let activity = self.activity.clone();
        let result = self.run_inner(&cancelled);
        *status.lock().unwrap() = match result {
            Ok(()) => ServerStatus::Stopped,
            Err(_) if cancelled() => ServerStatus::Stopped,
            Err(error) => ServerStatus::Failed(error.into()),
        };
        let mut snapshot = (**activity.lock().unwrap()).clone();
        snapshot.progress.clear();
        snapshot.pending_requests = 0;
        *activity.lock().unwrap() = Arc::new(snapshot);
    }
    fn run_inner(self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        if cancelled() {
            return Ok(());
        }
        let root_uri = FileUri::from_path(&self.launch.root)?;
        let io = Transport::start(&self.launch, self.wake)?;
        let mut runtime = Runtime {
            io,
            capabilities: Capabilities::default(),
            ready: false,
            documents: HashMap::new(),
            requests: HashMap::new(),
            next_request: 0,
            next_version: 0,
            shutdown_answered: false,
            activity: Default::default(),
            stderr_revision: 0,
            stderr_copied: None,
            observed_at: Instant::now(),
            pulls: HashMap::new(),
            hint_pulls: HashMap::new(),
            lenses: HashMap::new(),
        };
        runtime.activity.value.process_id = Some(runtime.io.process_id());
        runtime.publish_activity(&self.activity);
        // kotlin-lsp, once it has imported this build before (its index is
        // in the cache): an import that keeps the libraries' sources it
        // fetched then rather than fetching them all again (30 to 60
        // seconds of each start on a large build). Go to Definition still
        // reaches them. `BED_KOTLIN_LSP_ARTIFACTS=1` fetches them anyway.
        let mut initialization_options = self.launch.config.initialization_options.clone();
        let imported_before = || {
            std::fs::read_dir(
                super::transport::server_cache(&self.launch.config.name, &self.launch.root).join("system"),
            )
            .is_ok_and(|mut entries| entries.next().is_some())
        };
        if initialization_options.is_null()
            && self.launch.config.name == "kotlin-lsp"
            && std::env::var("BED_KOTLIN_LSP_ARTIFACTS").as_deref() != Ok("1")
            && imported_before()
        {
            initialization_options = json!({
                "projects": [{
                    "type": "gradle",
                    "path": root_uri.as_str(),
                    "downloadAdditionalArtifacts": false,
                }],
            });
        }
        runtime.request("initialize", json!({
            "processId":std::process::id(),"clientInfo":{"name":"bed"},"rootUri":root_uri.as_str(),
            "workspaceFolders":[{"uri":root_uri.as_str(),"name":self.launch.root.file_name().unwrap_or_default().to_string_lossy()}],
            "initializationOptions":initialization_options,
                "capabilities":{"experimental":{"serverStatusNotification":true,"commands":{"commands":["rust-analyzer.showReferences"]}},"general":{"positionEncodings":["utf-8","utf-16"]},"window":{"workDoneProgress":true},
                "workspace":{"configuration":true,"workspaceFolders":true,"inlayHint":{"refreshSupport":true},"codeLens":{"refreshSupport":true},"applyEdit":true,"workspaceEdit":{"documentChanges":true,"resourceOperations":[]}},
                "textDocument":{"synchronization":{"didSave":true,"dynamicRegistration":false},"definition":{"linkSupport":true},
                    "hover":{"contentFormat":["markdown","plaintext"]},"callHierarchy":{"dynamicRegistration":false},"typeHierarchy":{"dynamicRegistration":false},
                    "completion":{"contextSupport":true,"completionItem":{"snippetSupport":true,"documentationFormat":["markdown","plaintext"],"insertReplaceSupport":true,"labelDetailsSupport":true,"resolveSupport":{"properties":["documentation","detail","additionalTextEdits"]}}},
                    "signatureHelp":{"contextSupport":true,"signatureInformation":{"documentationFormat":["markdown","plaintext"],"parameterInformation":{"labelOffsetSupport":true},"activeParameterSupport":true}},"publishDiagnostics":{"versionSupport":true},"diagnostic":{"dynamicRegistration":false,"relatedDocumentSupport":false},
                    "codeAction":{"codeActionLiteralSupport":{"codeActionKind":{"valueSet":["","quickfix","refactor","refactor.extract","refactor.inline","refactor.rewrite","source","source.organizeImports"]}},"resolveSupport":{"properties":["edit"]},"dataSupport":true,"disabledSupport":true},
                    "rename":{"prepareSupport":false},"references":{},"formatting":{},"inlayHint":{"dynamicRegistration":false},"codeLens":{"dynamicRegistration":false}}}
        }), Pending::Initialize)?;
        let result = (|| {
            while !cancelled() {
                for _ in 0..32 {
                    if cancelled() {
                        return Ok(());
                    }
                    match self.commands.try_recv() {
                        Ok(mut admitted) => {
                            runtime.command(admitted.command.take().unwrap(), &self.events)?
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                    }
                }
                for message in runtime.io.pump(Duration::from_millis(100))? {
                    if cancelled() {
                        return Ok(());
                    }
                    runtime.message(message, &self.launch, &self.events)?;
                    if runtime.ready {
                        *self.status.lock().unwrap() = ServerStatus::Ready;
                    }
                }
                runtime.expire(&self.events)?;
                runtime.pull_due()?;
                runtime.hints_due()?;
                if runtime.observed_at.elapsed() >= Duration::from_millis(100) {
                    runtime.publish_activity(&self.activity);
                }
                if runtime.io.exited()? {
                    return Err("Language server exited".into());
                }
            }
            Ok(())
        })();
        let stderr =
            String::from_utf8_lossy(&runtime.io.stderr.iter().copied().collect::<Vec<_>>())
                .into_owned();
        runtime.shutdown(&self.launch, &self.events);
        runtime.activity.stopped();
        runtime.publish_activity(&self.activity);
        result.map_err(|error| {
            if stderr.trim().is_empty() {
                error
            } else if let Some(hint) = install_hint(&stderr) {
                format!("{error}\n{}\n{hint}", stderr.trim())
            } else {
                format!("{error}\n{}", stderr.trim())
            }
        })
    }
}
/// What to do when rustup's proxy ran but the toolchain lacks the server:
/// rustup puts a `rust-analyzer` proxy on the path whether or not the
/// component is installed.
fn install_hint(stderr: &str) -> Option<&'static str> {
    (stderr.contains("Unknown binary 'rust-analyzer") && stderr.contains("toolchain"))
        .then_some("Install it with `rustup component add rust-analyzer`")
}

/// One report per problem: kotlin-lsp sends some twice, as an inspection and
/// as the compiler's warning ("Expression is unused" and "Expression is
/// unused."), where IntelliJ shows one. Same place, same severity and the
/// same words make one; it's faded if either says so.
fn merge_duplicates(items: &mut Vec<Diagnostic>) {
    let words = |message: &str| message.trim().trim_end_matches('.').to_lowercase();
    let mut kept: Vec<Diagnostic> = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        if let Some(same) = kept.iter_mut().find(|other| {
            other.range == item.range
                && other.severity == item.severity
                && words(&other.message) == words(&item.message)
        }) {
            same.unnecessary |= item.unnecessary;
            same.deprecated |= item.deprecated;
        } else {
            kept.push(item);
        }
    }
    *items = kept;
}

/// Whether a diagnostic is about unused code (shown faded, as IntelliJ
/// does), by its code or its message, for servers that don't tag it.
fn unused(code: &str, message: &str) -> bool {
    let code = code.to_ascii_lowercase();
    // Not "unused_must_use": a value dropped, not code to fade.
    (code.contains("unused") && !code.contains("must_use") && !code.contains("results"))
        || message.contains(" is never used")
        || message.contains(" is not used")
        || message.starts_with("Unused ")
}

#[cfg(test)]
#[test]
fn a_problem_reported_twice_shows_once() {
    let item = |message: &str, unnecessary| Diagnostic {
        range: 4..9,
        severity: DiagnosticSeverity::Warning,
        message: message.into(),
        unnecessary,
        deprecated: false,
    };
    let mut items = vec![
        item("Expression is unused", true),
        item("Expression is unused.", false),
        item("Something else", false),
    ];
    merge_duplicates(&mut items);
    assert_eq!(items.len(), 2);
    assert!(items[0].unnecessary);
}

#[cfg(test)]
#[test]
fn unused_code_is_known_without_a_tag() {
    assert!(unused("UNUSED_VARIABLE", "Variable 'a' is never used"));
    assert!(unused("", "Parameter 'b' is never used"));
    assert!(unused("UnusedSymbol", "Property \"c\" is never used"));
    assert!(!unused("unused_must_use", "unused `Result` that must be used"));
    assert!(!unused("TYPE_MISMATCH", "Type mismatch"));
}

#[cfg(test)]
#[test]
fn rustup_without_the_component_says_how_to_install_it() {
    let stderr = "error: Unknown binary 'rust-analyzer.exe' in official toolchain \
                  'nightly-x86_64-pc-windows-msvc'.";
    assert!(install_hint(stderr).is_some());
    assert!(install_hint("error: something else").is_none());
}

impl Runtime {
    fn publish_activity(&mut self, shared: &Mutex<Arc<ServerActivity>>) {
        self.observed_at = Instant::now();
        let value = &mut self.activity.value;
        if value.documents != self.documents.len() || value.pending_requests != self.requests.len()
        {
            value.documents = self.documents.len();
            value.pending_requests = self.requests.len();
            self.activity.dirty = true;
        }
        // Its log, copied at most once a second: a chatty server writes it
        // constantly, and nobody reads it that often.
        if self.stderr_revision != self.io.stderr_revision
            && self.stderr_copied.is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            self.stderr_copied = Some(Instant::now());
            value.stderr =
                String::from_utf8_lossy(&self.io.stderr.iter().copied().collect::<Vec<_>>())
                    .into_owned()
                    .into();
            self.stderr_revision = self.io.stderr_revision;
            self.activity.dirty = true;
        }
        if self.activity.dirty {
            *shared.lock().unwrap() = Arc::new(self.activity.value.clone());
            self.activity.dirty = false;
        }
    }
    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.io
            .send(json!({"jsonrpc":"2.0","method":method,"params":params}))
    }
    fn request(&mut self, method: &str, params: Value, kind: Pending) -> Result<(), String> {
        if self.requests.len() >= MAX_REQUESTS {
            return Err("Too many language server requests".into());
        }
        self.next_request = self
            .next_request
            .checked_add(1)
            .ok_or("Language server request IDs exhausted; restart required")?;
        self.io.send(
            json!({"jsonrpc":"2.0","id":self.next_request,"method":method,"params":params}),
        )?;
        // Searching the whole project (a big Gradle build mid-index) takes
        // longer than answering about one place.
        let patience = match &kind {
            Pending::Ask {
                kind: AskKind::References | AskKind::Rename | AskKind::Implementations,
                ..
            } => Duration::from_secs(180),
            // kotlin-lsp answers `initialize` once it has read the build's
            // model (seconds, more on a busy machine).
            Pending::Initialize => Duration::from_secs(120),
            _ => Duration::from_secs(20),
        };
        self.requests.insert(
            self.next_request,
            Request {
                kind,
                deadline: Instant::now() + patience,
            },
        );
        Ok(())
    }
    fn publish(events: &Events, event: Event) -> Result<(), String> {
        events.send(event)
    }
    fn command(
        &mut self,
        command: Command,
        events: &Events,
    ) -> Result<(), String> {
        match command {
            Command::Cancel { panel, kind } => {
                self.cancel_queries(panel, kind)?;
            }
            Command::LanguageQuery { origin, query } => {
                let kind = query.kind();
                self.cancel_queries(origin.panel, kind)?;
                let byte = query.byte();
                let result = (|| {
                    if !self.ready
                        || !match kind {
                            QueryKind::Hover => self.capabilities.hover,
                            QueryKind::Completion => self.capabilities.completion,
                            QueryKind::Resolve => self.capabilities.resolve,
                            QueryKind::Signature => self.capabilities.signature_help,
                        }
                    {
                        return Err(
                            "This language server has no ready provider for this request".into(),
                        );
                    }
                    let doc = self
                        .documents
                        .get(&origin.document)
                        .ok_or("LSP document is detached")?;
                    if doc.update.revision != origin.revision {
                        return Err("Language request is stale".into());
                    }
                    if self.capabilities.change == 0 && doc.update.revision != 0 {
                        return Err("Server does not synchronize document changes".into());
                    }
                    let position = self
                        .capabilities
                        .encoding
                        .position(&doc.update.text, byte)?;
                    let mut params =
                        json!({"textDocument":{"uri":doc.update.uri.as_str()},"position":position});
                    let mut source = doc.update.text.clone();
                    let (method, item) = match query {
                        LanguageQuery::Hover { .. } => ("textDocument/hover", None),
                        LanguageQuery::Completion { context, .. } => {
                            params["context"] = context;
                            ("textDocument/completion", None)
                        }
                        LanguageQuery::Resolve { item, .. } => {
                            params = (*item.value).clone();
                            // Its ranges are in the text it was offered for.
                            source = item.source.clone();
                            ("completionItem/resolve", Some((*item.value).clone()))
                        }
                        LanguageQuery::Signature { context, .. } => {
                            params["context"] = context;
                            ("textDocument/signatureHelp", None)
                        }
                    };
                    self.request(
                        method,
                        params,
                        Pending::LanguageQuery {
                            origin,
                            kind,
                            byte,
                            item,
                            source,
                        },
                    )
                })();
                if let Err(error) = result {
                    Self::publish(
                        events,
                        Event::Intelligence {
                            origin,
                            kind,
                            result: Err(error),
                        },
                    )?;
                }
            }
            Command::Update(mut update) => {
                if self
                    .documents
                    .iter()
                    .any(|(key, doc)| *key != update.key && doc.update.uri == update.uri)
                {
                    return Self::publish(
                        events,
                        Event::DocumentError {
                            document: update.key,
                            message:
                                "Another canonical document already owns this URI in the server"
                                    .into(),
                        },
                    );
                }
                if update.text.len() > MAX_SOURCE_BYTES {
                    self.close(update.key)?;
                    return Self::publish(
                        events,
                        Event::DocumentError {
                            document: update.key,
                            message: "LSP is limited to 8 MiB; plain editing remains available"
                                .into(),
                        },
                    );
                }
                if !self.documents.contains_key(&update.key)
                    && self.documents.len() >= MAX_DOCUMENTS
                {
                    return Self::publish(
                        events,
                        Event::DocumentError {
                            document: update.key,
                            message: "Server document limit (128) reached".into(),
                        },
                    );
                }
                let old = self.documents.remove(&update.key);
                if old.as_ref().is_some_and(|old| {
                    old.update.uri != update.uri || old.update.language != update.language
                }) {
                    return Err(
                        "LSP source identity changed without retiring its attachment".into(),
                    );
                }
                self.cancel_document(update.key, events)?;
                let (version, opened, saved, diagnostics) = if let Some(old) = old {
                    self.sync_update(&old, &update)?;
                    (
                        if old.update.revision == update.revision {
                            old.version
                        } else {
                            self.next_version
                        },
                        old.opened,
                        old.saved,
                        old.diagnostics,
                    )
                } else {
                    if self.ready {
                        self.open(&update)?;
                    }
                    (
                        self.next_version,
                        self.ready && self.capabilities.open_close,
                        None,
                        Vec::new(),
                    )
                };
                // The retained canonical root is sufficient for the next batch.
                // Applied journal entries can otherwise retain obsolete history.
                update.changes = None;
                let key = update.key;
                self.documents.insert(
                    update.key,
                    SyncedDocument {
                        update,
                        version,
                        opened,
                        saved,
                        diagnostics,
                    },
                );
                self.schedule_pulls(key)?;
            }
            Command::Close(key) => {
                self.cancel_document(key, events)?;
                self.close(key)?;
            }
            Command::Saved { document, text } => {
                if let Some(mut doc) = self.documents.remove(&document) {
                    if self.ready {
                        self.save(&doc.update.uri, &text)?;
                    } else {
                        doc.saved = Some(text);
                    }
                    self.documents.insert(document, doc);
                }
            }
            Command::Ask { origin, ask } => {
                let kind = ask.kind();
                // A newer look for usages or symbols replaces the last: the
                // server stops working on it (only the latest is shown).
                if matches!(kind, AskKind::References | AskKind::Symbols) {
                    self.cancel_where(|pending| {
                        matches!(pending, Pending::Ask { kind: k, .. } if *k == kind)
                    })?;
                }
                if let Err(error) = self.ask(origin, ask) {
                    Self::publish(
                        events,
                        Event::Answer {
                            origin,
                            kind,
                            result: Err(error),
                        },
                    )?;
                }
            }
            Command::Definition { origin, byte } => {
                self.cancel_where(|pending| matches!(pending, Pending::Definition(_)))?;
                let result = (|| {
                    if !self.ready || !self.capabilities.definition {
                        return Err("This language server has no ready definition provider".into());
                    }
                    let doc = self
                        .documents
                        .get(&origin.document)
                        .ok_or("LSP document is detached")?;
                    if doc.update.revision != origin.revision {
                        return Err("Definition request is stale".into());
                    }
                    if self.capabilities.change == 0 && doc.version > 0 && doc.update.revision != 0
                    {
                        return Err("Server does not synchronize document changes".into());
                    }
                    let position = self
                        .capabilities
                        .encoding
                        .position(&doc.update.text, byte)?;
                    self.request(
                        "textDocument/definition",
                        json!({"textDocument":{"uri":doc.update.uri.as_str()},"position":position}),
                        Pending::Definition(origin),
                    )
                })();
                if let Err(error) = result {
                    Self::publish(
                        events,
                        Event::Definition {
                            origin,
                            result: Err(error),
                        },
                    )?;
                }
            }
        }
        Ok(())
    }
    /// Cancel the requests on their way that `which` picks.
    fn cancel_where(&mut self, which: impl Fn(&Pending) -> bool) -> Result<(), String> {
        let ids: Vec<_> = self
            .requests
            .iter()
            .filter_map(|(id, request)| which(&request.kind).then_some(*id))
            .collect();
        for id in ids {
            self.requests.remove(&id);
            self.notify("$/cancelRequest", json!({"id":id}))?;
        }
        Ok(())
    }
    fn cancel_queries(&mut self, panel: u64, kind: QueryKind) -> Result<(), String> {
        let ids: Vec<_> = self.requests.iter().filter_map(|(id,r)| matches!(r.kind, Pending::LanguageQuery { origin, kind: k, .. } if origin.panel == panel && k == kind).then_some(*id)).collect();
        for id in ids {
            self.requests.remove(&id);
            self.notify("$/cancelRequest", json!({"id":id}))?;
        }
        Ok(())
    }
    /// After `edited` changed (or opened): its problems asked for once
    /// typing settles, the other documents' a little later (a server with
    /// inter-file dependencies re-checks them too); a request for older text
    /// is dropped.
    fn schedule_pulls(&mut self, edited: DocumentKey) -> Result<(), String> {
        if self.ready && (self.capabilities.inlay_hints || self.capabilities.code_lens) {
            self.hint_pulls.insert(edited, Instant::now() + HINTS_AFTER_EDIT);
        }
        if !self.ready || !self.capabilities.pull_diagnostics {
            return Ok(());
        }
        let now = Instant::now();
        self.cancel_where(
            |kind| matches!(kind, Pending::PullDiagnostics { key, .. } if *key == edited),
        )?;
        self.pulls.insert(edited, now + PULL_AFTER_EDIT);
        let others: Vec<DocumentKey> = self
            .documents
            .keys()
            .copied()
            .filter(|key| *key != edited)
            .collect();
        for key in others {
            let due = self.pulls.entry(key).or_insert(now + PULL_OTHERS_AFTER);
            *due = (*due).max(now + PULL_AFTER_EDIT);
        }
        Ok(())
    }
    /// Ask for the inlay hints of the documents that are due (the whole
    /// document each), after any completion on its way.
    fn hints_due(&mut self) -> Result<(), String> {
        if self.hint_pulls.is_empty() {
            return Ok(());
        }
        let completing = self.requests.values().any(|r| {
            matches!(r.kind, Pending::LanguageQuery { kind: QueryKind::Completion, .. })
        });
        if completing {
            return Ok(());
        }
        let now = Instant::now();
        let due: Vec<DocumentKey> = self
            .hint_pulls
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(key, _)| *key)
            .collect();
        for key in due {
            let asking = self.requests.values().any(|r| {
                matches!(r.kind, Pending::InlayHints { key: k, .. } | Pending::CodeLens { key: k, .. } if k == key)
            });
            if asking {
                continue;
            }
            self.hint_pulls.remove(&key);
            let Some(doc) = self.documents.get(&key).filter(|doc| doc.opened) else {
                continue;
            };
            let (uri, version) = (doc.update.uri.as_str().to_owned(), doc.version);
            // To the text's very end (a line past it is an error to some).
            let end = self.capabilities.encoding.position(&doc.update.text, doc.update.text.len())?;
            if self.capabilities.inlay_hints {
                self.request(
                    "textDocument/inlayHint",
                    json!({"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":0},"end":end}}),
                    Pending::InlayHints { key, version },
                )?;
            }
            if self.capabilities.code_lens {
                self.request(
                    "textDocument/codeLens",
                    json!({"textDocument":{"uri":uri}}),
                    Pending::CodeLens { key, version },
                )?;
            }
        }
        Ok(())
    }

    /// Every open document's inlay hints asked for again soon (a server
    /// answers none while it's loading).
    fn refresh_hints(&mut self) {
        if !self.ready || !(self.capabilities.inlay_hints || self.capabilities.code_lens) {
            return;
        }
        let at = Instant::now() + HINTS_AFTER_EDIT;
        let keys: Vec<DocumentKey> = self.documents.keys().copied().collect();
        for key in keys {
            self.hint_pulls.entry(key).or_insert(at);
        }
    }

    /// A lens's count (`3 references`): shown; a command without a number
    /// (`Run`, `Debug`) isn't, as the gutter has those.
    fn lens_title(value: &Value) -> Option<String> {
        let title = value["command"]["title"].as_str()?.trim();
        title.chars().any(|c| c.is_ascii_digit()).then(|| title.to_owned())
    }

    /// The code lenses for `key`: those with their titles kept, the others
    /// filled in (a few dozen at most), each publishing what's known so far.
    fn report_lenses(&mut self, key: DocumentKey, version: i32, raw: &[Value], events: &Events) -> Result<(), String> {
        let Some(doc) = self.documents.get(&key) else {
            return Ok(());
        };
        let text = doc.update.text.clone();
        let mut shown = Vec::new();
        let mut unresolved = Vec::new();
        for value in raw.iter().take(400) {
            let Ok(position) = serde_json::from_value(value["range"]["start"].clone()) else {
                continue;
            };
            let Ok(byte) = self.capabilities.encoding.offset(&text, position) else {
                continue;
            };
            if value["command"].is_object() {
                if let Some(title) = Self::lens_title(value) {
                    shown.push((byte, title));
                }
            } else if self.capabilities.code_lens_resolve {
                unresolved.push((byte, value.clone()));
            }
        }
        self.lenses.insert(key, (version, shown));
        self.publish_lenses(key, events)?;
        for (byte, lens) in unresolved.into_iter().take(60) {
            if self.requests.len() + 8 >= MAX_REQUESTS {
                break;
            }
            self.request("codeLens/resolve", lens, Pending::ResolveLens { key, version, byte })?;
        }
        Ok(())
    }

    fn publish_lenses(&self, key: DocumentKey, events: &Events) -> Result<(), String> {
        let (Some(doc), Some((_, shown))) = (self.documents.get(&key), self.lenses.get(&key)) else {
            return Ok(());
        };
        let lenses = crate::editor::InlayHints::from_chips(&doc.update.text, doc.update.revision, shown.clone());
        Self::publish(events, Event::CodeLens { document: doc.update.key, lenses: Arc::new(lenses) })
    }

    /// The server's inlay hints for `key` as the editor draws them.
    fn report_hints(&self, key: DocumentKey, raw: &[Value], events: &Events) -> Result<(), String> {
        let Some(doc) = self.documents.get(&key) else {
            return Ok(());
        };
        let text = &doc.update.text;
        let mut hints = Vec::new();
        for value in raw.iter().take(20000) {
            let Ok(position) = serde_json::from_value(value["position"].clone()) else {
                continue;
            };
            let Ok(byte) = self.capabilities.encoding.offset(text, position) else {
                continue;
            };
            let label = match &value["label"] {
                Value::String(label) => label.clone(),
                Value::Array(parts) => parts
                    .iter()
                    .filter_map(|part| part["value"].as_str())
                    .collect(),
                _ => continue,
            };
            // One insertion (rust-analyzer's type written out): what a
            // double-click on it puts in the code.
            let insert = match value["textEdits"].as_array().map(Vec::as_slice) {
                Some([edit]) => serde_json::from_value::<ProtocolRange>(edit["range"].clone())
                    .ok()
                    .filter(|range| range.start == range.end)
                    .and_then(|range| self.capabilities.encoding.offset(text, range.start).ok())
                    .zip(edit["newText"].as_str().map(str::to_owned)),
                _ => None,
            };
            hints.push(crate::editor::InlayHint {
                byte,
                label,
                parameter: value["kind"].as_u64() == Some(2),
                insert,
            });
        }
        let hints = crate::editor::InlayHints::new(text, doc.update.revision, hints);
        Self::publish(events, Event::InlayHints { document: doc.update.key, hints: Arc::new(hints) })
    }

    /// Ask for the problems of the documents that are due, one request each.
    fn pull_due(&mut self) -> Result<(), String> {
        if self.pulls.is_empty() {
            return Ok(());
        }
        let now = Instant::now();
        // A completion on its way goes first: a server works on a file's
        // problems and a list for it together slowly (kotlin-lsp a second
        // each), and the list is what's waited on.
        let completing = self.requests.values().any(|r| {
            matches!(r.kind, Pending::LanguageQuery { kind: QueryKind::Completion, .. })
        });
        if completing {
            return Ok(());
        }
        let due: Vec<DocumentKey> = self
            .pulls
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(key, _)| *key)
            .collect();
        for key in due {
            let asking = self.requests.values().any(
                |r| matches!(r.kind, Pending::PullDiagnostics { key: k, .. } if k == key),
            );
            if asking {
                continue;
            }
            self.pulls.remove(&key);
            let Some(doc) = self.documents.get(&key).filter(|doc| doc.opened) else {
                continue;
            };
            let (uri, version) = (doc.update.uri.as_str().to_owned(), doc.version);
            self.request(
                "textDocument/diagnostic",
                json!({"textDocument":{"uri":uri}}),
                Pending::PullDiagnostics { key, version },
            )?;
        }
        Ok(())
    }
    fn version(&mut self) -> Result<i32, String> {
        self.next_version = self
            .next_version
            .checked_add(1)
            .ok_or("LSP versions exhausted; restart required")?;
        Ok(self.next_version)
    }
    fn open(&mut self, update: &DocumentUpdate) -> Result<(), String> {
        let version = self.version()?;
        if self.capabilities.open_close {
            self.notify("textDocument/didOpen",json!({"textDocument":{"uri":update.uri.as_str(),"languageId":update.language,"version":version,"text":update.text.to_string()}}))?;
        }
        Ok(())
    }
    fn sync_update(&mut self, old: &SyncedDocument, update: &DocumentUpdate) -> Result<(), String> {
        if !self.ready || old.update.revision == update.revision {
            return Ok(());
        }
        let version = self.version()?;
        if self.capabilities.change == 0 {
            return Ok(());
        }
        let mut changes = Vec::new();
        if self.capabilities.change == 2
            && let Some((base, edits)) = &update.changes
            && *base == old.update.revision
        {
            let mut text = old.update.text.clone();
            for edit in edits {
                let range = edit.range();
                // Canonical UTF-8 edits can split CRLF (for example a
                // literal Find/Replace). LSP has no position between
                // CR and LF; synchronize that batch as a full refresh.
                let (Ok(start), Ok(end)) = (
                    self.capabilities.encoding.position(&text, range.start),
                    self.capabilities.encoding.position(&text, range.end),
                ) else {
                    changes.clear();
                    break;
                };
                changes.push(json!({"range":{"start":start,"end":end},"text":edit.replacement().to_string()}));
                edit.apply(&mut text)?;
            }
        }
        if changes.is_empty() {
            changes.push(json!({"text":update.text.to_string()}));
        }
        self.notify("textDocument/didChange",json!({"textDocument":{"uri":update.uri.as_str(),"version":version},"contentChanges":changes}))
    }
    fn close(&mut self, key: DocumentKey) -> Result<(), String> {
        if let Some(doc) = self.documents.remove(&key)
            && doc.opened
        {
            self.notify(
                "textDocument/didClose",
                json!({"textDocument":{"uri":doc.update.uri.as_str()}}),
            )?;
        }
        Ok(())
    }
    fn save(&mut self, uri: &FileUri, text: &TextBuffer) -> Result<(), String> {
        if !self.capabilities.save {
            return Ok(());
        }
        let mut params = json!({"textDocument":{"uri":uri.as_str()}});
        if self.capabilities.include_text {
            params["text"] = Value::String(text.to_string());
        }
        self.notify("textDocument/didSave", params)
    }
    fn cancel_document(
        &mut self,
        document: DocumentKey,
        events: &Events,
    ) -> Result<(), String> {
        let ids: Vec<_> = self
            .requests
            .iter()
            .filter_map(|(id, r)| {
                let cancelled = match &r.kind {
                    Pending::Definition(origin) => origin.document == document,
                    // Completions are answered about the text they asked
                    // about, and filtered as the typing goes on.
                    Pending::LanguageQuery { origin, kind, .. } => {
                        origin.document == document && !kind.outlives_edits()
                    }
                    _ => false,
                };
                cancelled.then_some(*id)
            })
            .collect();
        for id in ids {
            let request = self.requests.remove(&id).unwrap();
            self.notify("$/cancelRequest", json!({"id":id}))?;
            if let Pending::Definition(origin) = request.kind {
                Self::publish(
                    events,
                    Event::Definition {
                        origin,
                        result: Err("Document changed".into()),
                    },
                )?;
            }
        }
        Ok(())
    }
    fn message(
        &mut self,
        message: Value,
        launch: &Launch,
        events: &Events,
    ) -> Result<(), String> {
        if let Value::Array(messages) = message {
            for message in messages {
                self.message(message, launch, events)?;
            }
            return Ok(());
        }
        // Kept, not published on its own: a chatty server (kotlin-lsp sends
        // thousands of import-log lines) would have the whole activity cloned
        // for every one. Whatever a message changes marks it dirty itself.
        self.activity.value.last_activity = Some(Instant::now());
        if let Some(method) = message.get("method") {
            let method = method.as_str().ok_or("Invalid LSP method")?;
            if let Some(id) = message.get("id") {
                if !(id.is_string() || id.as_i64().is_some_and(|n| i32::try_from(n).is_ok())) {
                    return Err("Invalid LSP request ID".into());
                }
                let params = &message["params"];
                let result = match method {
                    "workspace/configuration" => {
                        let items = params["items"]
                            .as_array()
                            .ok_or("Invalid configuration request")?;
                        if items.len() > 1024 {
                            return Err("Configuration request exceeds limit".into());
                        }
                        Some(Value::Array(
                            items
                                .iter()
                                .map(|item| {
                                    let section = item["section"].as_str().unwrap_or("");
                                    if section.is_empty() {
                                        launch.config.settings.clone()
                                    } else if let Some(value) = launch.config.settings.get(section)
                                    {
                                        value.clone()
                                    } else {
                                        section
                                            .split('.')
                                            .fold(Some(&launch.config.settings), |v, k| {
                                                v.and_then(|v| v.get(k))
                                            })
                                            .cloned()
                                            .unwrap_or(Value::Null)
                                    }
                                })
                                .collect(),
                        ))
                    }
                    "workspace/workspaceFolders" => Some(
                        json!([{"uri":FileUri::from_path(&launch.root)?.as_str(),"name":launch.root.file_name().unwrap_or_default().to_string_lossy()}]),
                    ),
                    "window/workDoneProgress/create" => {
                        if let Err(error) = self.activity.create(&params["token"]) {
                            self.io.send(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":error}}))?;
                            return Ok(());
                        }
                        Some(Value::Null)
                    }
                    "window/showMessageRequest" => {
                        self.activity.message(params);
                        Some(Value::Null)
                    }
                    // The server knows more now (its project loaded).
                    "workspace/inlayHint/refresh" | "workspace/codeLens/refresh" => {
                        self.refresh_hints();
                        Some(Value::Null)
                    }
                    // Edits the server makes itself (running a command).
                    // Applied by the app; answered as applied once handed on.
                    "workspace/applyEdit" => Some(
                        match parse_workspace_edit(&params["edit"], self.capabilities.encoding) {
                            Ok(edit) => match Self::publish(events, Event::ApplyEdit(edit)) {
                                Ok(()) => json!({"applied": true}),
                                Err(error) => json!({"applied": false, "failureReason": error}),
                            },
                            Err(error) => json!({"applied": false, "failureReason": error}),
                        },
                    ),
                    _ => None,
                };
                self.io.send(match result { Some(result) => json!({"jsonrpc":"2.0","id":id,"result":result}), None => json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not supported"}}) })?;
            } else if method == "textDocument/publishDiagnostics" && self.ready {
                self.diagnostics(&message["params"], events)?;
                // Checked: what it infers is likely there now too.
                self.refresh_hints();
            } else if method == "experimental/serverStatus" {
                if let Err(error) = self.activity.project_status(&message["params"]) {
                    self.activity.log(MessageKind::Warning, &error);
                }
                if message["params"]["quiescent"] == true {
                    self.refresh_hints();
                }
            } else if method == "$/progress" {
                if let Err(error) = self.activity.progress(&message["params"]) {
                    self.activity.log(MessageKind::Warning, &error);
                }
            } else if matches!(method, "window/logMessage" | "window/showMessage") {
                self.activity.message(&message["params"]);
            }
            return Ok(());
        }
        let id = message["id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .ok_or("Invalid LSP response ID")?;
        if message.get("result").is_some() == message.get("error").is_some() {
            return Err("LSP response requires exactly one result or error".into());
        }
        let Some(request) = self.requests.remove(&id) else {
            return Ok(());
        }; // Late cancelled reply.
        let result = if let Some(error) = message.get("error") {
            Err(error["message"]
                .as_str()
                .unwrap_or("Language server request failed")
                .to_owned())
        } else {
            Ok(&message["result"])
        };
        match request.kind {
            Pending::Initialize => {
                let result = result?;
                self.capabilities = capabilities(result)?;
                self.activity.value.server_name = result["serverInfo"]["name"]
                    .as_str()
                    .map(crate::lsp::activity::bounded);
                self.activity.value.server_version = result["serverInfo"]["version"]
                    .as_str()
                    .map(crate::lsp::activity::bounded);
                self.activity.value.encoding = Some(self.capabilities.encoding);
                self.activity.value.synchronization = Some(match self.capabilities.change {
                    1 => "Full",
                    2 => "Incremental",
                    _ => "None",
                });
                self.activity.value.supports_definition = self.capabilities.definition;
                self.activity.value.supports_hover = self.capabilities.hover;
                self.activity.value.supports_completion = self.capabilities.completion;
                self.activity.value.supports_completion_resolve = self.capabilities.resolve;
                self.activity.value.supports_signature_help = self.capabilities.signature_help;
                let characters = |key: &str| -> Vec<String> {
                    result["capabilities"]["signatureHelpProvider"][key]
                        .as_array()
                        .map(|values| {
                            values
                                .iter()
                                .filter_map(Value::as_str)
                                .take(64)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default()
                };
                self.activity.value.signature_triggers = characters("triggerCharacters");
                self.activity.value.signature_retriggers = characters("retriggerCharacters");
                self.activity.value.completion_triggers =
                    result["capabilities"]["completionProvider"]["triggerCharacters"]
                        .as_array()
                        .map(|values| {
                            values
                                .iter()
                                .filter_map(Value::as_str)
                                .take(64)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                self.notify("initialized", json!({}))?;
                self.notify(
                    "workspace/didChangeConfiguration",
                    json!({"settings":launch.config.settings}),
                )?;
                self.ready = true;
                let docs = std::mem::take(&mut self.documents);
                for (key, mut doc) in docs {
                    self.open(&doc.update)?;
                    doc.version = self.next_version;
                    doc.opened = self.capabilities.open_close;
                    if let Some(text) = doc.saved.take() {
                        self.save(&doc.update.uri, &text)?;
                    }
                    self.documents.insert(key, doc);
                    self.pulls.insert(key, Instant::now() + PULL_AFTER_EDIT);
                    if self.capabilities.inlay_hints || self.capabilities.code_lens {
                        self.hint_pulls.insert(key, Instant::now() + HINTS_AFTER_EDIT);
                    }
                }
            }
            Pending::CodeLens { key, version } => {
                let current = self
                    .documents
                    .get(&key)
                    .is_some_and(|doc| doc.version == version);
                match result {
                    Ok(Value::Array(items)) if current => self.report_lenses(key, version, &items, events)?,
                    Ok(_) => {}
                    Err(_) if current => {
                        self.hint_pulls.insert(key, Instant::now() + PULL_RETRY_AFTER);
                    }
                    Err(_) => {}
                }
            }
            Pending::ResolveLens { key, version, byte } => {
                let current = self.lenses.get(&key).is_some_and(|(v, _)| *v == version)
                    && self.documents.get(&key).is_some_and(|doc| doc.version == version);
                if current
                    && let Ok(value) = result
                    && let Some(title) = Self::lens_title(&value)
                {
                    if let Some((_, shown)) = self.lenses.get_mut(&key) {
                        shown.push((byte, title));
                    }
                    self.publish_lenses(key, events)?;
                }
            }
            Pending::InlayHints { key, version } => {
                let current = self
                    .documents
                    .get(&key)
                    .is_some_and(|doc| doc.version == version);
                match result {
                    Ok(Value::Array(items)) if current => self.report_hints(key, &items, events)?,
                    Ok(_) => {}
                    // Busy, or the text changed: asked again soon.
                    Err(_) if current => {
                        self.hint_pulls.insert(key, Instant::now() + PULL_RETRY_AFTER);
                    }
                    Err(_) => {}
                }
            }
            Pending::PullDiagnostics { key, version } => {
                let current = self
                    .documents
                    .get(&key)
                    .is_some_and(|doc| doc.version == version);
                match result {
                    Ok(report) if current && report["kind"] == "full" => {
                        let items = report["items"].as_array().cloned().unwrap_or_default();
                        self.report_diagnostics(key, Some(version), &items, events)?;
                    }
                    // "unchanged", or for text that has changed since.
                    Ok(_) => {}
                    // Busy or cancelled (the text changed): asked again soon.
                    Err(_) if current => {
                        self.pulls.insert(key, Instant::now() + PULL_RETRY_AFTER);
                    }
                    Err(_) => {}
                }
            }
            Pending::Definition(origin) => {
                let result = result.and_then(|value| locations(value, self.capabilities.encoding));
                // In a library: its text first, for the file it opens as.
                if let Ok(found) = &result
                    && let Some(first) = found.first()
                    && let path = first.uri.path()
                    && let Some(uri) = super::protocol::library_uri(&path)
                    && !path.is_file()
                {
                    let pending = Pending::LibrarySource {
                        origin,
                        locations: found.clone(),
                        path,
                    };
                    self.request(
                        "workspace/textDocumentContent",
                        json!({"uri": uri}),
                        pending,
                    )?;
                    return Ok(());
                }
                Self::publish(events, Event::Definition { origin, result })?;
            }
            Pending::LibrarySource {
                origin,
                locations,
                path,
            } => {
                let written = result.and_then(|value| {
                    let text = value["text"]
                        .as_str()
                        .ok_or("The server sent no text for this library file")?;
                    write_library_file(&path, text)
                });
                let result = written
                    .map(|()| locations)
                    .map_err(|error| format!("Couldn't show the library's source: {error}"));
                Self::publish(events, Event::Definition { origin, result })?;
            }
            Pending::LanguageQuery {
                origin,
                kind,
                byte,
                item,
                source,
            } => {
                let parsed = result.and_then(|value| {
                    let doc = self
                        .documents
                        .get(&origin.document)
                        .ok_or("LSP document is detached")?;
                    if doc.update.revision != origin.revision && !kind.outlives_edits() {
                        return Err("Language request is stale".into());
                    }
                    match kind {
                        QueryKind::Hover => Ok(Intelligence::Hover(parse_hover(
                            value,
                            &source,
                            self.capabilities.encoding,
                        )?)),
                        QueryKind::Signature => Ok(Intelligence::Signature(
                            parse_signature_help(value, self.capabilities.encoding)?,
                        )),
                        QueryKind::Completion => Ok(Intelligence::Completion(parse_completions(
                            value,
                            &source,
                            byte,
                            self.capabilities.encoding,
                        )?)),
                        QueryKind::Resolve => {
                            let mut merged = item.unwrap_or_default();
                            let object = value.as_object().ok_or("Invalid resolved completion")?;
                            for (key, value) in object {
                                merged[key] = value.clone();
                            }
                            Ok(Intelligence::Resolved(parse_completion(
                                &merged,
                                &source,
                                byte,
                                self.capabilities.encoding,
                            )?))
                        }
                    }
                });
                Self::publish(
                    events,
                    Event::Intelligence {
                        origin,
                        kind,
                        result: parsed,
                    },
                )?;
            }
            Pending::Ask { origin, kind } => {
                let encoding = self.capabilities.encoding;
                let uri = self
                    .documents
                    .get(&origin.document)
                    .map(|doc| doc.update.uri.clone());
                let answer = result.and_then(|value| {
                    Ok(match kind {
                        AskKind::CodeActions | AskKind::OrganizeImports => {
                            Answer::CodeActions(parse_code_actions(value)?)
                        }
                        AskKind::ResolveCodeAction => Answer::CodeAction(parse_code_action(value)?),
                        AskKind::Command => Answer::Done,
                        AskKind::Rename => Answer::Edit(if value.is_null() {
                            WorkspaceEdit {
                                files: Vec::new(),
                                encoding,
                            }
                        } else {
                            parse_workspace_edit(value, encoding)?
                        }),
                        AskKind::References => {
                            Answer::References(parse_references(value, encoding)?)
                        }
                        AskKind::Implementations | AskKind::TypeDefinition => Answer::Implementations(
                            super::edits::parse_locations(value, encoding)?,
                        ),
                        AskKind::Symbols => {
                            Answer::Symbols(super::edits::parse_symbols(value, encoding)?)
                        }
                        AskKind::PrepareCalls | AskKind::PrepareTypes | AskKind::Calls | AskKind::Types => {
                            Answer::Hierarchy(super::edits::parse_hierarchy(&value, kind)?)
                        }
                        AskKind::Format => Answer::Edit(WorkspaceEdit {
                            files: vec![FileEdit {
                                uri: uri.ok_or("LSP document is detached")?,
                                edits: parse_text_edits(value)?,
                            }],
                            encoding,
                        }),
                    })
                });
                Self::publish(
                    events,
                    Event::Answer {
                        origin,
                        kind,
                        result: answer,
                    },
                )?;
            }
            Pending::Shutdown => self.shutdown_answered = true,
        }
        Ok(())
    }
    /// Send `ask` for its document, as the server has it.
    fn ask(&mut self, origin: RequestOrigin, ask: Ask) -> Result<(), String> {
        let kind = ask.kind();
        let provided = match kind {
            AskKind::CodeActions | AskKind::OrganizeImports => self.capabilities.code_action,
            AskKind::ResolveCodeAction => self.capabilities.code_action_resolve,
            AskKind::Command => true,
            AskKind::Rename => self.capabilities.rename,
            AskKind::References => self.capabilities.references,
            AskKind::Implementations => self.capabilities.implementation,
            AskKind::TypeDefinition => self.capabilities.type_definition,
            AskKind::Format => self.capabilities.formatting,
            AskKind::Symbols => self.capabilities.workspace_symbols,
            AskKind::PrepareCalls | AskKind::Calls => self.capabilities.call_hierarchy,
            AskKind::PrepareTypes | AskKind::Types => self.capabilities.type_hierarchy,
        };
        if !self.ready || !provided {
            return Err("This language server can't do that".into());
        }
        let doc = self
            .documents
            .get(&origin.document)
            .ok_or("LSP document is detached")?;
        if doc.update.revision != origin.revision {
            return Err("The text has changed since".into());
        }
        let encoding = self.capabilities.encoding;
        let text = &doc.update.text;
        let document = serde_json::json!({ "uri": doc.update.uri.as_str() });
        let (method, params) = match ask {
            Ask::CodeActions { range } => {
                let range = ProtocolRange {
                    start: encoding.position(text, range.start)?,
                    end: encoding.position(text, range.end)?,
                };
                let diagnostics: Vec<Value> = doc
                    .diagnostics
                    .iter()
                    .filter(|diagnostic| {
                        serde_json::from_value::<ProtocolRange>(diagnostic["range"].clone())
                            .is_ok_and(|at| overlaps(&at, &range))
                    })
                    .cloned()
                    .collect();
                (
                    "textDocument/codeAction",
                    json!({"textDocument": document, "range": range,
                        "context": {"diagnostics": diagnostics, "triggerKind": 1}}),
                )
            }
            Ask::OrganizeImports => {
                let range = ProtocolRange {
                    start: encoding.position(text, 0)?,
                    end: encoding.position(text, text.len())?,
                };
                (
                    "textDocument/codeAction",
                    json!({"textDocument": document, "range": range,
                        "context": {"diagnostics": [], "only": ["source.organizeImports"], "triggerKind": 1}}),
                )
            }
            Ask::ResolveCodeAction(action) => ("codeAction/resolve", (*action).clone()),
            Ask::Command(command) => (
                "workspace/executeCommand",
                json!({"command": command["command"], "arguments": command["arguments"]}),
            ),
            Ask::Rename { byte, name } => (
                "textDocument/rename",
                json!({"textDocument": document, "position": encoding.position(text, byte)?,
                    "newName": name}),
            ),
            Ask::References { byte } => (
                "textDocument/references",
                json!({"textDocument": document, "position": encoding.position(text, byte)?,
                    "context": {"includeDeclaration": true}}),
            ),
            Ask::Implementations { byte } => (
                "textDocument/implementation",
                json!({"textDocument": document, "position": encoding.position(text, byte)?}),
            ),
            Ask::TypeDefinition { byte } => (
                "textDocument/typeDefinition",
                json!({"textDocument": document, "position": encoding.position(text, byte)?}),
            ),
            Ask::Symbols { query } => ("workspace/symbol", json!({"query": query})),
            Ask::PrepareCalls { byte } => (
                "textDocument/prepareCallHierarchy",
                json!({"textDocument": document, "position": encoding.position(text, byte)?}),
            ),
            Ask::PrepareTypes { byte } => (
                "textDocument/prepareTypeHierarchy",
                json!({"textDocument": document, "position": encoding.position(text, byte)?}),
            ),
            Ask::Calls { item, incoming } => (
                if incoming { "callHierarchy/incomingCalls" } else { "callHierarchy/outgoingCalls" },
                json!({"item": *item}),
            ),
            Ask::Types { item, supertypes } => (
                if supertypes { "typeHierarchy/supertypes" } else { "typeHierarchy/subtypes" },
                json!({"item": *item}),
            ),
            Ask::Format { tab_size, spaces } => (
                "textDocument/formatting",
                json!({"textDocument": document,
                    "options": {"tabSize": tab_size, "insertSpaces": spaces}}),
            ),
        };
        self.request(method, params, Pending::Ask { origin, kind })
    }
    fn diagnostics(
        &mut self,
        params: &Value,
        events: &Events,
    ) -> Result<(), String> {
        let uri = FileUri::parse(params["uri"].as_str().ok_or("Diagnostic URI missing")?)?;
        let Some(doc) = self.documents.values().find(|doc| doc.update.uri == uri) else {
            return Ok(());
        };
        let version = match params.get("version").filter(|v| !v.is_null()) {
            Some(v) => Some(
                v.as_i64()
                    .and_then(|v| i32::try_from(v).ok())
                    .ok_or("Invalid diagnostic version")?,
            ),
            None => None,
        };
        if version.is_some_and(|v| v != doc.version) {
            return Ok(());
        }
        let key = doc.update.key;
        let raw = params["diagnostics"]
            .as_array()
            .ok_or("Invalid diagnostics")?
            .clone();
        self.report_diagnostics(key, version, &raw, events)
    }
    /// The server's problems for `key` (sent, or asked for), at `version`:
    /// to its editors.
    fn report_diagnostics(
        &mut self,
        key: DocumentKey,
        version: Option<i32>,
        raw: &[Value],
        events: &Events,
    ) -> Result<(), String> {
        let Some(doc) = self.documents.get(&key) else {
            return Ok(());
        };
        if raw.len() > 10000 {
            return Self::publish(
                events,
                Event::DocumentError {
                    document: doc.update.key,
                    message: "Diagnostic report exceeds 10,000 entries".into(),
                },
            );
        }
        let mut items = Vec::with_capacity(raw.len());
        for value in raw {
            let range = serde_json::from_value(value["range"].clone())
                .map_err(|_| "Invalid diagnostic range")?;
            let range = self.capabilities.encoding.range(&doc.update.text, range)?;
            let message = value["message"]
                .as_str()
                .ok_or("Invalid diagnostic message")?;
            let message: String = message.chars().take(4096).collect();
            let code = match &value["code"] {
                Value::String(code) => code.clone(),
                Value::Number(code) => code.to_string(),
                _ => String::new(),
            };
            if crate::lint::hidden(&doc.update.text, range.start, &code, &message) {
                continue;
            }
            let severity = match value["severity"].as_u64().unwrap_or(1) {
                1 => DiagnosticSeverity::Error,
                2 => DiagnosticSeverity::Warning,
                3 => DiagnosticSeverity::Information,
                _ => DiagnosticSeverity::Hint,
            };
            // Tag 1: unnecessary (unused) code. kotlin-lsp doesn't tag its
            // unused variables and parameters: known by what they say.
            let unnecessary = value["tags"]
                .as_array()
                .is_some_and(|tags| tags.iter().any(|tag| tag.as_u64() == Some(1)))
                || unused(&code, &message);
            // Tag 2: deprecated code, struck through.
            let deprecated = value["tags"]
                .as_array()
                .is_some_and(|tags| tags.iter().any(|tag| tag.as_u64() == Some(2)));
            items.push(Diagnostic {
                range,
                severity,
                message: message.into(),
                unnecessary,
                deprecated,
            });
        }
        merge_duplicates(&mut items);
        let key = doc.update.key;
        let kept = raw.to_vec();
        let result = Self::publish(
            events,
            Event::Diagnostics {
                document: doc.update.key,
                report: Arc::new(Diagnostics::new(
                    doc.update.revision,
                    version.is_some(),
                    items,
                )),
            },
        );
        if let Some(doc) = self.documents.get_mut(&key) {
            doc.diagnostics = kept;
        }
        if result.is_ok() {
            self.activity.analysis_changed();
        }
        result
    }
    fn expire(&mut self, events: &Events) -> Result<(), String> {
        let ids: Vec<_> = self
            .requests
            .iter()
            .filter_map(|(id, r)| (r.deadline <= Instant::now()).then_some(*id))
            .collect();
        for id in ids {
            let request = self.requests.remove(&id).unwrap();
            match request.kind {
                Pending::Initialize => {
                    return Err("Language server initialization timed out".into());
                }
                Pending::PullDiagnostics { key, .. } => {
                    self.notify("$/cancelRequest", json!({"id":id}))?;
                    self.pulls.insert(key, Instant::now() + PULL_RETRY_AFTER);
                }
                Pending::InlayHints { key, .. } | Pending::CodeLens { key, .. } => {
                    self.notify("$/cancelRequest", json!({"id":id}))?;
                    self.hint_pulls.insert(key, Instant::now() + PULL_RETRY_AFTER);
                }
                Pending::ResolveLens { .. } => {
                    self.notify("$/cancelRequest", json!({"id":id}))?;
                }
                Pending::Definition(origin) | Pending::LibrarySource { origin, .. } => {
                    self.notify("$/cancelRequest", json!({"id":id}))?;
                    Self::publish(
                        events,
                        Event::Definition {
                            origin,
                            result: Err("Definition request timed out".into()),
                        },
                    )?;
                }
                Pending::LanguageQuery { origin, kind, .. } => {
                    self.notify("$/cancelRequest", json!({"id":id}))?;
                    Self::publish(
                        events,
                        Event::Intelligence {
                            origin,
                            kind,
                            result: Err("Language request timed out".into()),
                        },
                    )?;
                }
                Pending::Ask { origin, kind } => {
                    self.notify("$/cancelRequest", json!({"id":id}))?;
                    Self::publish(
                        events,
                        Event::Answer {
                            origin,
                            kind,
                            result: Err("The language server took too long".into()),
                        },
                    )?;
                }
                Pending::Shutdown => {}
            }
        }
        Ok(())
    }
    fn shutdown(&mut self, launch: &Launch, events: &Events) {
        self.requests.clear();
        if self.ready
            && self
                .request("shutdown", Value::Null, Pending::Shutdown)
                .is_ok()
        {
            let until = Instant::now() + Duration::from_millis(500);
            while !self.shutdown_answered && Instant::now() < until {
                let Ok(messages) = self.io.pump(Duration::from_millis(20)) else {
                    break;
                };
                for message in messages {
                    if message.get("method").is_none() {
                        let _ = self.message(message, launch, events);
                    }
                }
                if self.io.exited().unwrap_or(true) {
                    break;
                }
            }
        }
        let _ = self.notify("exit", Value::Null);
        let until = Instant::now() + Duration::from_millis(100);
        // Draining exit bytes is not the same as the server having consumed
        // them. Give it the remaining grace period to exit before signalling.
        while Instant::now() < until && !self.io.exited().unwrap_or(true) {
            if self.io.pump(Duration::from_millis(10)).is_err() {
                break;
            }
        }
        self.io.stop();
    }
}
fn capabilities(result: &Value) -> Result<Capabilities, String> {
    let c = result["capabilities"]
        .as_object()
        .ok_or("Invalid initialize capabilities")?;
    let encoding = match c
        .get("positionEncoding")
        .and_then(Value::as_str)
        .unwrap_or("utf-16")
    {
        "utf-8" => Encoding::Utf8,
        "utf-16" => Encoding::Utf16,
        _ => return Err("Unsupported server position encoding".into()),
    };
    let mut out = Capabilities {
        encoding,
        pull_diagnostics: c
            .get("diagnosticProvider")
            .is_some_and(|v| v == true || v.is_object()),
        inlay_hints: c
            .get("inlayHintProvider")
            .is_some_and(|v| v == true || v.is_object()),
        code_lens: c.get("codeLensProvider").is_some_and(Value::is_object),
        code_lens_resolve: c
            .get("codeLensProvider")
            .is_some_and(|v| v["resolveProvider"] == true),
        definition: c
            .get("definitionProvider")
            .is_some_and(|v| v == true || v.is_object()),
        hover: c
            .get("hoverProvider")
            .is_some_and(|v| v == true || v.is_object()),
        completion: c.get("completionProvider").is_some_and(Value::is_object),
        resolve: c
            .get("completionProvider")
            .is_some_and(|v| v["resolveProvider"] == true),
        signature_help: c.get("signatureHelpProvider").is_some_and(Value::is_object),
        code_action: c
            .get("codeActionProvider")
            .is_some_and(|v| v == true || v.is_object()),
        code_action_resolve: c
            .get("codeActionProvider")
            .is_some_and(|v| v["resolveProvider"] == true),
        rename: c
            .get("renameProvider")
            .is_some_and(|v| v == true || v.is_object()),
        workspace_symbols: c
            .get("workspaceSymbolProvider")
            .is_some_and(|v| !v.is_null() && v != &Value::Bool(false)),
        references: c
            .get("referencesProvider")
            .is_some_and(|v| v == true || v.is_object()),
        implementation: c
            .get("implementationProvider")
            .is_some_and(|v| v == true || v.is_object()),
        type_definition: c
            .get("typeDefinitionProvider")
            .is_some_and(|v| v == true || v.is_object()),
        call_hierarchy: c
            .get("callHierarchyProvider")
            .is_some_and(|v| v == true || v.is_object()),
        type_hierarchy: c
            .get("typeHierarchyProvider")
            .is_some_and(|v| v == true || v.is_object()),
        formatting: c
            .get("documentFormattingProvider")
            .is_some_and(|v| v == true || v.is_object()),
        ..Default::default()
    };
    if let Some(sync) = c.get("textDocumentSync").filter(|s| !s.is_null()) {
        if let Some(options) = sync.as_object() {
            out.open_close = match options.get("openClose") {
                Some(Value::Bool(v)) => *v,
                None => false,
                _ => return Err("Invalid openClose capability".into()),
            };
            out.change = match options.get("change") {
                Some(v) => v
                    .as_u64()
                    .filter(|n| *n <= 2)
                    .ok_or("Invalid synchronization kind")?,
                None => 0,
            };
            match options.get("save").filter(|v| !v.is_null()) {
                Some(Value::Bool(value)) => out.save = *value,
                Some(Value::Object(save)) => {
                    out.save = true;
                    out.include_text = match save.get("includeText") {
                        Some(Value::Bool(v)) => *v,
                        None => false,
                        _ => return Err("Invalid save includeText capability".into()),
                    };
                }
                None => {}
                _ => return Err("Invalid save capability".into()),
            }
        } else {
            out.change = sync
                .as_u64()
                .filter(|n| *n <= 2)
                .ok_or("Invalid synchronization kind")?;
            out.open_close = out.change != 0;
        }
    }
    Ok(out)
}
/// A library's file as the server showed it, read-only (it's not the
/// project's to change).
fn write_library_file(path: &std::path::Path, text: &str) -> Result<(), String> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, text).map_err(|e| e.to_string())?;
    let mut permissions = std::fs::metadata(path)
        .map_err(|e| e.to_string())?
        .permissions();
    permissions.set_readonly(true);
    let _ = std::fs::set_permissions(path, permissions);
    Ok(())
}

fn locations(value: &Value, encoding: Encoding) -> Result<Vec<Location>, String> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let values = if let Some(values) = value.as_array() {
        values.as_slice()
    } else {
        std::slice::from_ref(value)
    };
    if values.len() > 128 {
        return Err("Definition result exceeds 128 targets".into());
    }
    values
        .iter()
        .map(|v| {
            let uri = super::protocol::location_uri(
                v.get("targetUri")
                    .or_else(|| v.get("uri"))
                    .and_then(Value::as_str)
                    .ok_or("Missing definition URI")?,
            )?;
            let range = serde_json::from_value(
                v.get("targetSelectionRange")
                    .or_else(|| v.get("range"))
                    .ok_or("Missing definition range")?
                    .clone(),
            )
            .map_err(|_| "Invalid definition range")?;
            Ok(Location {
                uri,
                range,
                encoding,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capabilities_follow_protocol_defaults_and_boolean_semantics() {
        let c = capabilities(&json!({"capabilities":{}})).unwrap();
        assert_eq!(c.change, 0);
        assert!(!c.open_close);
        assert!(!c.save);
        assert_eq!(c.encoding, Encoding::Utf16);
        assert!(!c.pull_diagnostics);
        // kotlin-lsp's: problems asked for.
        let c = capabilities(&json!({"capabilities":{"diagnosticProvider":{"interFileDependencies":true,"workspaceDiagnostics":false}}})).unwrap();
        assert!(c.pull_diagnostics);
        let c=capabilities(&json!({"capabilities":{"positionEncoding":"utf-8","textDocumentSync":{"openClose":false,"change":2,"save":false}}})).unwrap();
        assert_eq!(c.encoding, Encoding::Utf8);
        assert!(!c.open_close);
        assert!(!c.save);
        for c in [
            json!({"textDocumentSync":2.5}),
            json!({"positionEncoding":"utf-32"}),
            json!({"textDocumentSync":{"change":4}}),
        ] {
            assert!(capabilities(&json!({"capabilities":c})).is_err());
        }
    }
}
