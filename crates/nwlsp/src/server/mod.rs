//! LSP transport and protocol conversion for the protocol-neutral IDE API.
//!
//! All language work is delegated to an [`crate::ide::IdeDatabase`] backed by
//! the incremental analysis database. This module owns only JSON-RPC lifecycle,
//! generated `lsp-types` parameter validation, cancellation, and DTO
//! conversion.

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    error::Error,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError, bounded};
use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use lsp_types as lsp;
use notify::{Config, EventKind, PollWatcher, RecursiveMode, Watcher};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use crate::{
    analysis::{AnalysisHost, Change, manifest},
    ide::{
        CallHierarchyCall, CallHierarchyItem, CancellationToken, CodeAction, CodeLens,
        CommandResult, Completion, CompletionKind, ContentChange, Diagnostic, DiskChangeKind,
        Document, DocumentId, DocumentLink, DocumentUpdate, FoldingRange, FormattingOptions, Hover,
        IdeCapabilities, IdeDatabase, IdeError, IdeSnapshot, Initialization, InlayHint,
        InlayHintKind, Location, OpaqueId, Position, PositionEncoding, Range, RenamePreparation,
        SelectionRange, SemanticToken, Severity, Signature, Symbol, SymbolKind, TextEdit,
        WorkspaceFolder, WorkspaceFolderChange, WorkspaceSymbol,
    },
};

/// Maximum number of queued requests and notifications waiting for workers.
const WORK_QUEUE_CAPACITY: usize = 64;
/// Number of bounded worker threads used for requests and notification work.
const WORKER_COUNT: usize = 4;

/// Stable semantic-token legend used by the server and clients.
pub const SEMANTIC_TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "class",
    "enum",
    "interface",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "event",
    "function",
    "method",
    "macro",
    "keyword",
    "modifier",
    "comment",
    "string",
    "number",
    "regexp",
    "operator",
];

/// A running server. The analysis implementation is injected so this module
/// cannot silently instantiate an alternate parser or legacy service.
#[derive(Clone)]
pub struct ServerState {
    /// Injected incremental analysis database.
    pub database:        Arc<dyn IdeDatabase>,
    configuration:       Arc<Mutex<ServerConfiguration>>,
    token_cache:         Arc<Mutex<HashMap<DocumentId, TokenCache>>>,
    requests:            Arc<Mutex<HashMap<RequestId, RequestEntry>>>,
    progress:            Arc<Mutex<HashMap<String, CancellationToken>>>,
    open_documents:      Arc<Mutex<BTreeSet<DocumentId>>>,
    fallback_watcher:    Arc<Mutex<Option<FallbackWatcher>>>,
    next_progress:       Arc<std::sync::atomic::AtomicU64>,
    shutting_down:       Arc<std::sync::atomic::AtomicBool>,
    initialization:      Arc<Mutex<Option<Initialization>>>,
    watches_registered:  Arc<std::sync::atomic::AtomicBool>,
    next_request_ticket: Arc<std::sync::atomic::AtomicU64>,
    latest_mutations:    Arc<Mutex<HashMap<MutationScope, u64>>>,
    mutations:           Arc<Mutex<HashMap<u64, CancellationToken>>>,
}

/// Generic editor-facing parameter-name presentation policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ParameterNameHintMode {
    /// Never show parameter-name hints.
    Off,
    /// Show hints only when the argument is a literal.
    Literals,
    /// Show hints for every argument whose name is known.
    All,
}

/// Generic editor-facing server settings. These are transport concerns: the
/// analysis adapter computes protocol-neutral hint metadata, while clients
/// can adjust presentation without reparsing NWScript.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ServerConfiguration {
    /// Parameter-name hint policy.
    parameter_names: ParameterNameHintMode,
    /// Show inferred values for enum members whose values were implicit.
    enum_values:     bool,
}

impl Default for ServerConfiguration {
    fn default() -> Self {
        Self {
            parameter_names: ParameterNameHintMode::Literals,
            enum_values:     true,
        }
    }
}

impl ServerConfiguration {
    fn update(&mut self, settings: &Value) {
        fn visit(configuration: &mut ServerConfiguration, value: &Value) {
            let Some(object) = value.as_object() else {
                return;
            };
            if let Some(value) = object.get("parameterNames").and_then(Value::as_str) {
                configuration.parameter_names = match value.to_ascii_lowercase().as_str() {
                    "off" => ParameterNameHintMode::Off,
                    "all" => ParameterNameHintMode::All,
                    "literals" => ParameterNameHintMode::Literals,
                    _ => configuration.parameter_names,
                };
            }
            if let Some(value) = object.get("enumValues").and_then(Value::as_bool) {
                configuration.enum_values = value;
            }
            // Accept the two documented nesting points while ignoring all
            // unrelated editor configuration.
            if let Some(value) = object.get("nwlsp") {
                visit(configuration, value);
            }
            if let Some(value) = object.get("inlayHints") {
                visit(configuration, value);
            }
        }
        visit(self, settings);
    }
}

#[derive(Clone, Debug)]
struct RequestEntry {
    token:  CancellationToken,
    key:    Option<RequestSupersessionKey>,
    ticket: u64,
}

/// A document-local ephemeral-read identity. Requests with the same method
/// and document are safe to supersede only for cursor-driven, read-only
/// views; user actions and edits retain their own ordering and response.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct RequestSupersessionKey {
    method:   String,
    document: DocumentId,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum MutationScope {
    Document(DocumentId),
    Workspace,
}

#[derive(Clone, Debug)]
struct TokenCache {
    result_id: String,
    /// The wire representation is a flat sequence of five unsigned integers per
    /// token. Keeping that representation in the cache is important: LSP
    /// semantic-token edits index this flat sequence, not an array of
    /// five-element arrays.
    data:      Vec<u32>,
}

impl ServerState {
    /// Construct server state around an analysis adapter.
    pub fn new(database: Arc<dyn IdeDatabase>) -> Self {
        Self {
            database,
            configuration: Arc::new(Mutex::new(ServerConfiguration::default())),
            token_cache: Arc::new(Mutex::new(HashMap::new())),
            requests: Arc::new(Mutex::new(HashMap::new())),
            progress: Arc::new(Mutex::new(HashMap::new())),
            open_documents: Arc::new(Mutex::new(BTreeSet::new())),
            fallback_watcher: Arc::new(Mutex::new(None)),
            next_progress: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            initialization: Arc::new(Mutex::new(None)),
            watches_registered: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            next_request_ticket: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            latest_mutations: Arc::new(Mutex::new(HashMap::new())),
            mutations: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn set_configuration(&self, settings: &Value) {
        if let Ok(mut configuration) = self.configuration.lock() {
            configuration.update(settings);
        }
    }

    fn configuration(&self) -> ServerConfiguration {
        self.configuration
            .lock()
            .map(|configuration| *configuration)
            .unwrap_or_default()
    }

    /// Return capabilities from the current analysis adapter.
    pub fn capabilities(&self) -> IdeCapabilities {
        self.database.snapshot().capabilities()
    }

    fn set_initialization(&self, initialization: Initialization) {
        if let Ok(mut current) = self.initialization.lock() {
            *current = Some(initialization);
        }
    }

    fn initialization(&self) -> Option<Initialization> {
        self.initialization
            .lock()
            .ok()
            .and_then(|value| value.clone())
    }

    fn cancel_requests(&self) {
        if let Ok(mut requests) = self.requests.lock() {
            for entry in requests.values() {
                entry.token.cancel();
            }
            // Shutdown/exit cannot produce useful responses for queued work.
            // Remove the entries now instead of retaining every canceled
            // request until a worker happens to dequeue it.
            requests.clear();
        }
        if let Ok(mut progress) = self.progress.lock() {
            for token in progress.values() {
                token.cancel();
            }
            progress.clear();
        }
        self.cancel_mutations();
    }

    fn register_mutation(&self, sequence: u64, cancellation: CancellationToken) {
        if let Ok(mut mutations) = self.mutations.lock() {
            mutations.insert(sequence, cancellation);
        }
    }

    fn complete_mutation(&self, sequence: u64) {
        if let Ok(mut mutations) = self.mutations.lock() {
            mutations.remove(&sequence);
        }
    }

    fn cancel_mutations(&self) {
        if let Ok(mut mutations) = self.mutations.lock() {
            for cancellation in mutations.values() {
                cancellation.cancel();
            }
            // Shutdown/exit cannot retain mutation handles while the worker
            // lane is being joined. A worker that is already running still
            // owns its cloned token and will observe cancellation directly.
            mutations.clear();
        }
    }

    fn prepare_request(
        &self,
        request_id: RequestId,
        token: CancellationToken,
        key: Option<RequestSupersessionKey>,
    ) -> u64 {
        let ticket = self
            .next_request_ticket
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut requests) = self.requests.lock() {
            // Duplicate request IDs are invalid according to JSON-RPC, but a
            // malformed client must not leave the earlier operation alive
            // under an inaccessible map entry.
            if let Some(previous) = requests.insert(
                request_id,
                RequestEntry {
                    token,
                    key,
                    ticket,
                },
            ) {
                previous.token.cancel();
            }
        }
        ticket
    }

    /// Activate a successfully queued query and cancel older queries with the
    /// same document-local supersession key. Activation is separate from
    /// insertion so a full bounded queue does not cancel work that was
    /// never actually scheduled.
    fn activate_request(&self, request_id: &RequestId, ticket: u64) {
        let Ok(requests) = self.requests.lock() else {
            return;
        };
        let Some(current) = requests.get(request_id) else {
            return;
        };
        if current.ticket != ticket {
            return;
        }
        let Some(key) = current.key.clone() else {
            return;
        };
        for entry in requests.values() {
            if entry.ticket != ticket && entry.key.as_ref() == Some(&key) {
                entry.token.cancel();
            }
        }
    }

    fn remove_request(&self, request_id: &RequestId, ticket: u64) {
        if let Ok(mut requests) = self.requests.lock()
            && requests
                .get(request_id)
                .is_some_and(|entry| entry.ticket == ticket)
        {
            requests.remove(request_id);
        }
    }

    fn request_is_current(&self, request_id: &RequestId, ticket: u64) -> bool {
        self.requests
            .lock()
            .ok()
            .and_then(|requests| requests.get(request_id).map(|entry| entry.ticket == ticket))
            .unwrap_or(false)
    }

    fn request_token(&self, request_id: &RequestId) -> Option<CancellationToken> {
        self.requests
            .lock()
            .ok()
            .and_then(|requests| requests.get(request_id).map(|entry| entry.token.clone()))
    }

    fn record_mutation(&self, scope: MutationScope, sequence: u64) {
        if let Ok(mut latest) = self.latest_mutations.lock() {
            latest.insert(scope, sequence);
        }
    }

    fn forget_mutation(&self, scope: &MutationScope, sequence: u64) {
        if let Ok(mut latest) = self.latest_mutations.lock()
            && latest
                .get(scope)
                .is_some_and(|current| *current == sequence)
        {
            latest.remove(scope);
        }
    }

    fn mutation_is_current(&self, scope: &MutationScope, sequence: u64) -> bool {
        let Ok(latest) = self.latest_mutations.lock() else {
            return false;
        };
        match scope {
            MutationScope::Workspace => latest
                .get(scope)
                .is_some_and(|current| *current == sequence),
            MutationScope::Document(_) => {
                latest
                    .get(scope)
                    .is_some_and(|current| *current == sequence)
                    && latest
                        .get(&MutationScope::Workspace)
                        .is_none_or(|current| *current <= sequence)
            }
        }
    }

    fn mutation_is_latest(&self, sequence: u64) -> bool {
        self.latest_mutations
            .lock()
            .map(|latest| latest.values().all(|current| *current <= sequence))
            .unwrap_or(false)
    }

    fn next_progress_token(&self) -> String {
        let number = self
            .next_progress
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("nwlsp-workspace-{number}")
    }

    fn register_progress(&self, token: String, cancellation: CancellationToken) {
        if let Ok(mut progress) = self.progress.lock() {
            progress.insert(token, cancellation);
        }
    }

    fn remove_progress(&self, token: &str) {
        if let Ok(mut progress) = self.progress.lock() {
            progress.remove(token);
        }
    }

    fn cancel_progress(&self, token: &str) {
        if let Ok(progress) = self.progress.lock()
            && let Some(cancellation) = progress.get(token)
        {
            cancellation.cancel();
        }
    }

    fn open_document(&self, document: DocumentId) {
        if let Ok(mut open_documents) = self.open_documents.lock() {
            open_documents.insert(document.clone());
        }
        // A repeated open is a new client synchronization epoch. Never let
        // semantic-token delta state from a previous epoch survive it.
        if let Ok(mut token_cache) = self.token_cache.lock() {
            token_cache.remove(&document);
        }
    }

    fn close_document(&self, document: &DocumentId) {
        if let Ok(mut open_documents) = self.open_documents.lock() {
            open_documents.remove(document);
        }
        if let Ok(mut token_cache) = self.token_cache.lock() {
            token_cache.remove(document);
        }
    }

    fn open_documents(&self) -> Vec<DocumentId> {
        self.open_documents
            .lock()
            .map(|documents| documents.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn install_fallback_watcher(&self, watcher: Option<FallbackWatcher>) {
        if let Ok(mut current) = self.fallback_watcher.lock() {
            *current = watcher;
        }
    }

    /// Apply a workspace-folder update to the server lifecycle state and to the
    /// fallback watcher as one transaction. The watcher builds all new
    /// subscriptions before replacing the old set, so a failed subscription
    /// leaves both the previous roots and subscriptions intact.
    fn apply_workspace_folder_change(&self, change: &WorkspaceFolderChange) -> Result<(), String> {
        let mut initialization = self
            .initialization
            .lock()
            .map_err(|error| format!("initialization lock poisoned: {error}"))?;
        let Some(current) = initialization.as_ref() else {
            return Ok(());
        };
        let mut roots = current.workspace_roots.clone();
        for removed in &change.removed {
            roots.retain(|root| root != removed);
        }
        for added in &change.added {
            if !roots.iter().any(|root| root == &added.uri) {
                roots.push(added.uri.clone());
            }
        }
        if !current.dynamic_file_watching {
            let paths = roots
                .iter()
                .filter_map(document_id_path)
                .collect::<Vec<_>>();
            let mut watcher = self
                .fallback_watcher
                .lock()
                .map_err(|error| format!("fallback watcher lock poisoned: {error}"))?;
            if let Some(watcher) = watcher.as_mut() {
                watcher
                    .update_roots(&paths)
                    .map_err(|error| error.to_string())?;
            }
        }
        if let Some(current) = initialization.as_mut() {
            current.workspace_roots = roots;
        }
        Ok(())
    }

    fn clear_fallback_watcher(&self) {
        if let Ok(mut watcher) = self.fallback_watcher.lock() {
            watcher.take();
        }
    }
}

/// Run stdio after the caller supplies its analysis adapter.
pub fn run_stdio_with_database(
    database: Arc<dyn IdeDatabase>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let (connection, io_threads) = Connection::stdio();
    let result = run_connection(connection, ServerState::new(database));
    let io_result = io_threads.join();
    result?;
    io_result.map_err(|error| Box::new(error) as Box<dyn Error + Send + Sync>)
}

/// The binary entry point is wired by the crate root once the concrete
/// `AnalysisHost` adapter is available. Keeping this function explicit makes
/// accidental use of a compatibility/legacy backend impossible.
pub fn run_stdio() -> Result<(), Box<dyn Error + Send + Sync>> {
    let host = Arc::new(AnalysisHost::new());
    let database = Arc::new(AnalysisHostAdapter {
        host,
        workspace_roots: Arc::new(Mutex::new(Vec::new())),
    });
    run_stdio_with_database(database)
}

/// The production stdio adapter. It supplies workspace roots to the
/// authoritative [`AnalysisHost`] while keeping protocol types in this server
/// module.
struct AnalysisHostAdapter {
    host:            Arc<AnalysisHost>,
    workspace_roots: Arc<Mutex<Vec<PathBuf>>>,
}

impl IdeDatabase for AnalysisHostAdapter {
    fn initialize(&self, initialization: &Initialization) -> Result<(), IdeError> {
        let roots = initialization
            .workspace_roots
            .iter()
            .filter_map(document_id_path)
            .collect::<Vec<_>>();
        let change = workspace_source_change(&roots, None)?;
        self.host
            .apply_change_shared(change)
            .map_err(|error| IdeError(error.to_string()))?;
        if let Ok(mut current) = self.workspace_roots.lock() {
            *current = initialization
                .workspace_roots
                .iter()
                .filter_map(document_id_path)
                .collect();
        }
        Ok(())
    }

    fn workspace_folders_changed(
        &self,
        change: WorkspaceFolderChange,
        cancellation: &CancellationToken,
    ) -> Result<(), IdeError> {
        if cancellation.is_canceled() {
            return Err(IdeError("analysis operation cancelled".to_owned()));
        }
        let current = self
            .workspace_roots
            .lock()
            .map_err(|error| IdeError(format!("workspace roots lock poisoned: {error}")))?
            .clone();
        let mut next = current;
        for removed in change.removed {
            if let Some(path) = document_id_path(&removed) {
                next.retain(|root| root != &path);
            }
        }
        for added in change.added {
            if let Some(path) = document_id_path(&added.uri)
                && !next.iter().any(|root| root == &path)
            {
                next.push(path);
            }
        }
        let change = workspace_source_change(&next, Some(cancellation))?;
        self.host
            .apply_change_shared(change)
            .map_err(|error| IdeError(error.to_string()))?;
        if let Ok(mut roots) = self.workspace_roots.lock() {
            *roots = next;
        }
        Ok(())
    }

    fn open(&self, document: Document, cancellation: &CancellationToken) -> Result<(), IdeError> {
        self.host.open(document, cancellation)
    }

    fn disk_changed(
        &self,
        _document: &DocumentId,
        path: &Path,
        cancellation: &CancellationToken,
    ) -> Result<(), IdeError> {
        if cancellation.is_canceled() {
            return Err(IdeError("analysis operation cancelled".to_owned()));
        }
        let bytes = std::fs::read(path).map_err(|error| IdeError(error.to_string()))?;
        let mut change = Change::new();
        change.set_disk_file(path.to_owned(), bytes);
        change.discover(path.to_owned());
        self.host
            .apply_change_shared(change)
            .map_err(|error| IdeError(error.to_string()))
    }

    fn disk_deleted(
        &self,
        _document: &DocumentId,
        path: &Path,
        cancellation: &CancellationToken,
    ) -> Result<(), IdeError> {
        if cancellation.is_canceled() {
            return Err(IdeError("analysis operation cancelled".to_owned()));
        }
        // Remove only the disk layer first: an unsaved overlay must remain
        // visible. Re-discovering the deleted manifest/source then lets the
        // authoritative project store transactionally replace a package
        // context with its detached synthetic context without attempting to
        // read a path that no longer exists.
        let mut change = Change::new();
        change.delete_disk_file(path.to_owned());
        change.discover(path.to_owned());
        self.host
            .apply_change_shared(change)
            .map_err(|error| IdeError(error.to_string()))
    }

    fn change(
        &self,
        update: DocumentUpdate,
        cancellation: &CancellationToken,
    ) -> Result<(), IdeError> {
        self.host.change(update, cancellation)
    }

    fn close(
        &self,
        document: &DocumentId,
        cancellation: &CancellationToken,
    ) -> Result<(), IdeError> {
        self.host.close(document, cancellation)
    }

    fn snapshot(&self) -> Arc<dyn IdeSnapshot> {
        self.host.snapshot()
    }
}

fn workspace_source_change(
    roots: &[PathBuf],
    cancellation: Option<&CancellationToken>,
) -> Result<Change, IdeError> {
    let mut change = Change::new().with_workspace_roots(roots.to_vec());
    for path in workspace_source_paths(roots, cancellation)? {
        if cancellation.is_some_and(CancellationToken::is_canceled) {
            return Err(IdeError("analysis operation cancelled".to_owned()));
        }
        // Workspace discovery is best-effort at the filesystem boundary.
        // Package resolution will produce an owned diagnostic for unreadable
        // manifest/dependency sources reached from another readable path.
        if let Ok(bytes) = std::fs::read(&path) {
            change.set_disk_file(path, bytes);
        }
    }
    Ok(change)
}

fn workspace_source_paths(
    roots: &[PathBuf],
    cancellation: Option<&CancellationToken>,
) -> Result<Vec<PathBuf>, IdeError> {
    let mut pending = roots.to_vec();
    pending.sort();
    pending.reverse();
    let workspace_roots = roots.iter().cloned().collect::<BTreeSet<_>>();
    let mut visited = std::collections::BTreeSet::new();
    let mut sources = Vec::new();
    while let Some(path) = pending.pop() {
        if cancellation.is_some_and(CancellationToken::is_canceled) {
            return Err(IdeError("analysis operation cancelled".to_owned()));
        }
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_file() {
            if is_watched_source(&path) {
                sources.push(path);
            }
            continue;
        }
        if !metadata.is_dir() {
            continue;
        }
        let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !visited.insert(canonical)
            || (!workspace_roots.contains(&path) && ignored_workspace_directory(&path))
        {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        let mut children = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        children.sort();
        children.reverse();
        pending.extend(children);
    }
    sources.sort();
    sources.dedup();
    Ok(sources)
}

fn ignored_workspace_directory(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            matches!(
                name,
                ".git" | "target" | "build" | "vendor" | "node_modules" | ".nwlsp"
            )
        })
}

fn document_id_path(document: &DocumentId) -> Option<PathBuf> {
    let url = Url::parse(document.as_str()).ok()?;
    (url.scheme() == "file")
        .then(|| url.to_file_path().ok())
        .flatten()
}

enum NotificationWork {
    Open(Document),
    Change(DocumentUpdate),
    Close(DocumentId),
    DiskChanged {
        document: DocumentId,
        path:     PathBuf,
        kind:     DiskChangeKind,
    },
    WorkspaceFolders {
        change:         WorkspaceFolderChange,
        progress_token: Option<String>,
    },
}

impl NotificationWork {
    fn scope(&self) -> MutationScope {
        match self {
            Self::Open(document) => MutationScope::Document(document.id.clone()),
            Self::Change(update) => MutationScope::Document(update.id.clone()),
            Self::Close(document) => MutationScope::Document(document.clone()),
            Self::DiskChanged {
                document, ..
            } => MutationScope::Document(document.clone()),
            Self::WorkspaceFolders {
                ..
            } => MutationScope::Workspace,
        }
    }
}

enum Work {
    Request {
        request: Request,
        token:   CancellationToken,
        ticket:  u64,
        barrier: u64,
        key:     Option<RequestSupersessionKey>,
    },
    Notification {
        work:         NotificationWork,
        completion:   Sender<Result<(), String>>,
        cancellation: CancellationToken,
        sequence:     u64,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum QueueError {
    Full,
    Closed,
}

/// A bounded request queue that can physically remove obsolete queued reads. A
/// crossbeam channel provides excellent throughput, but it cannot remove a
/// canceled item; under editor keystroke bursts those dead items could fill the
/// channel and reject the newest request. Workers still process requests
/// concurrently; this queue only serializes enqueue/dequeue bookkeeping.
struct RequestQueue {
    queue:    Mutex<VecDeque<Work>>,
    wake:     std::sync::Condvar,
    capacity: usize,
    closed:   std::sync::atomic::AtomicBool,
}

impl RequestQueue {
    fn new(capacity: usize) -> Self {
        Self {
            queue: Mutex::new(VecDeque::with_capacity(capacity)),
            wake: std::sync::Condvar::new(),
            capacity,
            closed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn try_push<F>(&self, work: Work, activate: F) -> Result<Vec<Work>, QueueError>
    where
        F: FnOnce(),
    {
        let Work::Request {
            key, ..
        } = &work
        else {
            return Err(QueueError::Closed);
        };
        let mut queue = self.queue.lock().map_err(|_poisoned| QueueError::Closed)?;
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(QueueError::Closed);
        }

        // Explicitly canceled requests are no longer useful even when their
        // method has no supersession key.  They are returned to the executor
        // so each receives the protocol cancellation response.
        let mut removed = Vec::new();
        let mut retained = VecDeque::with_capacity(self.capacity);
        while let Some(item) = queue.pop_front() {
            let Work::Request {
                token: item_token,
                key: item_key,
                ..
            } = &item
            else {
                continue;
            };
            let superseded = key.is_some() && item_key == key;
            if item_token.is_canceled() || superseded {
                removed.push(item);
            } else {
                retained.push_back(item);
            }
        }

        if retained.len() >= self.capacity {
            // No matching/canceled item made space. Restore the live queue;
            // the failed request never supersedes anything.
            *queue = retained;
            return Err(QueueError::Full);
        }
        retained.push_back(work);
        *queue = retained;
        // Keep the queue lock through activation. Workers cannot pop the new
        // request until all older same-key entries have been canceled, which
        // closes the tiny scheduling race between enqueue and activation.
        activate();
        self.wake.notify_one();
        Ok(removed)
    }

    fn pop(&self, stopping: &std::sync::atomic::AtomicBool) -> Option<Work> {
        let mut queue = self.queue.lock().ok()?;
        loop {
            if stopping.load(std::sync::atomic::Ordering::Acquire)
                || self.closed.load(std::sync::atomic::Ordering::Acquire)
            {
                return None;
            }
            if let Some(work) = queue.pop_front() {
                return Some(work);
            }
            queue = self
                .wake
                .wait_timeout(queue, std::time::Duration::from_millis(25))
                .ok()?
                .0;
        }
    }

    fn close(&self) {
        self.closed
            .store(true, std::sync::atomic::Ordering::Release);
        self.wake.notify_all();
    }
}

#[derive(Clone)]
struct MutationBarrier {
    next:      Arc<Mutex<u64>>,
    completed: Arc<(Mutex<u64>, std::sync::Condvar)>,
}

impl MutationBarrier {
    fn current(&self) -> u64 {
        self.next.lock().map(|next| *next).unwrap_or_default()
    }

    fn complete(&self, sequence: u64) {
        let (lock, wake) = &*self.completed;
        if let Ok(mut completed) = lock.lock() {
            if sequence > *completed {
                *completed = sequence;
            }
            wake.notify_all();
        }
    }

    fn wait(&self, sequence: u64, cancellation: &CancellationToken) -> bool {
        let (lock, wake) = &*self.completed;
        let mut completed = match lock.lock() {
            Ok(completed) => completed,
            Err(_) => return false,
        };
        while *completed < sequence {
            if cancellation.is_canceled() {
                return false;
            }
            let result = wake.wait_timeout(completed, std::time::Duration::from_millis(10));
            match result {
                Ok((next, _)) => completed = next,
                Err(_) => return false,
            }
        }
        !cancellation.is_canceled()
    }
}

#[derive(Clone)]
struct MutationScheduler {
    sender:  Sender<Work>,
    state:   ServerState,
    barrier: MutationBarrier,
}

impl MutationScheduler {
    fn try_send(
        &self,
        work: NotificationWork,
        cancellation: CancellationToken,
    ) -> Result<u64, Box<dyn Error + Send + Sync>> {
        let (completion, _receiver) = bounded(1);
        self.try_send_with_completion(work, cancellation, completion, false)
    }

    fn try_send_with_completion(
        &self,
        work: NotificationWork,
        cancellation: CancellationToken,
        completion: Sender<Result<(), String>>,
        blocking: bool,
    ) -> Result<u64, Box<dyn Error + Send + Sync>> {
        let scope = work.scope();
        let mut next = self
            .barrier
            .next
            .lock()
            .map_err(|error| format!("mutation sequence lock poisoned: {error}"))?;
        let sequence = next.saturating_add(1);
        // Record the latest queued mutation before handing it to the worker.
        // This lets a slow earlier mutation suppress diagnostics that are
        // already obsolete while preserving application order for every
        // document update.
        self.state.record_mutation(scope.clone(), sequence);
        self.state.register_mutation(sequence, cancellation.clone());
        let message = Work::Notification {
            work,
            completion,
            cancellation,
            sequence,
        };
        let result = if blocking {
            self.sender
                .send(message)
                .map_err(|error| TrySendError::Disconnected(error.0))
        } else {
            self.sender.try_send(message)
        };
        match result {
            Ok(()) => {
                *next = sequence;
                Ok(sequence)
            }
            Err(TrySendError::Full(_)) => {
                self.state.forget_mutation(&scope, sequence);
                self.state.complete_mutation(sequence);
                Err(Box::new(IdeError(
                    "nwlsp notification queue is full".to_owned(),
                )))
            }
            Err(TrySendError::Disconnected(_)) => {
                self.state.forget_mutation(&scope, sequence);
                self.state.complete_mutation(sequence);
                Err(Box::new(IdeError("nwlsp worker pool is closed".to_owned())))
            }
        }
    }
}

/// A bounded request executor plus a single serialized mutation lane.
///
/// The reader never waits for project discovery, VFS changes, or diagnostics.
/// Every mutation receives a monotonic barrier sequence; request workers wait
/// for the sequence observed when the request was read, so protocol ordering is
/// retained without blocking cancellation or shutdown messages in the reader.
struct WorkExecutor {
    request_queue:      Arc<RequestQueue>,
    mutation_sender:    Option<Sender<Work>>,
    mutation_scheduler: Option<MutationScheduler>,
    workers:            Vec<thread::JoinHandle<()>>,
    mutation_worker:    Option<thread::JoinHandle<()>>,
    stopping:           Arc<std::sync::atomic::AtomicBool>,
    state:              ServerState,
    output:             Sender<Message>,
}

impl WorkExecutor {
    fn new(
        state: &ServerState,
        output: &Sender<Message>,
    ) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let request_queue = Arc::new(RequestQueue::new(WORK_QUEUE_CAPACITY));
        let (mutation_sender, mutation_receiver) = bounded(WORK_QUEUE_CAPACITY);
        let stopping = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let barrier = MutationBarrier {
            next:      Arc::new(Mutex::new(0)),
            completed: Arc::new((Mutex::new(0), std::sync::Condvar::new())),
        };
        let mutation_scheduler = MutationScheduler {
            sender:  mutation_sender.clone(),
            state:   state.clone(),
            barrier: barrier.clone(),
        };
        let mut workers = Vec::with_capacity(WORKER_COUNT);
        for index in 0..WORKER_COUNT {
            let receiver = Arc::clone(&request_queue);
            let state = state.clone();
            let output = output.clone();
            let stopping = Arc::clone(&stopping);
            let barrier = barrier.clone();
            let worker = thread::Builder::new()
                .name(format!("nwlsp-worker-{index}"))
                .spawn(move || worker_loop(receiver, state, output, stopping, barrier))?;
            workers.push(worker);
        }
        let mutation_state = state.clone();
        let mutation_output = output.clone();
        let mutation_stopping = Arc::clone(&stopping);
        let mutation_barrier = barrier.clone();
        let mutation_worker = thread::Builder::new()
            .name("nwlsp-mutation-lane".to_owned())
            .spawn(move || {
                mutation_worker_loop(
                    mutation_receiver,
                    mutation_state,
                    mutation_output,
                    mutation_stopping,
                    mutation_barrier,
                );
            })?;
        Ok(Self {
            request_queue,
            mutation_sender: Some(mutation_sender),
            mutation_scheduler: Some(mutation_scheduler),
            workers,
            mutation_worker: Some(mutation_worker),
            stopping,
            state: state.clone(),
            output: output.clone(),
        })
    }

    fn try_request(
        &self,
        request: Request,
        token: CancellationToken,
        ticket: u64,
        barrier: u64,
        key: Option<RequestSupersessionKey>,
    ) -> Result<(), QueueError> {
        let request_id = request.id.clone();
        let state = self.state.clone();
        let removed = self.request_queue.try_push(
            Work::Request {
                request,
                token,
                ticket,
                barrier,
                key,
            },
            move || state.activate_request(&request_id, ticket),
        )?;
        for work in removed {
            let Work::Request {
                request,
                token,
                ticket,
                ..
            } = work
            else {
                continue;
            };
            token.cancel();
            self.state.remove_request(&request.id, ticket);
            let _ = self.output.send(Message::Response(Response::new_err(
                request.id,
                -32800,
                "request canceled".to_owned(),
            )));
        }
        Ok(())
    }

    fn notification_async(
        &self,
        work: NotificationWork,
        cancellation: CancellationToken,
    ) -> Result<(), Box<dyn Error + Send + Sync>> {
        // Client mutations are ordered and cannot be dropped or merged.  If
        // the bounded lane is full, this is deliberate backpressure: the
        // reader waits only after capacity is exhausted, while ordinary slow
        // mutations remain fully asynchronous and cancellation/shutdown stay
        // responsive.  Filesystem callbacks use the non-blocking path and
        // may safely lose a duplicate watcher event because the next event
        // re-reads the authoritative disk state.
        let scheduler = self
            .mutation_scheduler
            .as_ref()
            .ok_or_else(|| "nwlsp worker pool is closed".to_owned())?;
        let (completion, _receiver) = bounded(1);
        scheduler.try_send_with_completion(work, cancellation, completion, true)?;
        Ok(())
    }

    fn mutation_scheduler(&self) -> Option<MutationScheduler> {
        self.mutation_scheduler.clone()
    }

    fn current_barrier(&self) -> u64 {
        self.mutation_scheduler
            .as_ref()
            .map_or(0, |scheduler| scheduler.barrier.current())
    }
}

impl Drop for WorkExecutor {
    fn drop(&mut self) {
        // Stop workers explicitly instead of relying solely on all sender
        // clones disappearing. A filesystem watcher may still own a clone
        // while its callback thread is unwinding, and that must not deadlock
        // server shutdown.
        self.stopping
            .store(true, std::sync::atomic::Ordering::Release);
        self.request_queue.close();
        self.mutation_sender.take();
        self.mutation_scheduler.take();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
        if let Some(worker) = self.mutation_worker.take() {
            let _ = worker.join();
        }
    }
}

/// Server-side file watcher used when a client cannot register watched files.
///
/// Watch callbacks only enqueue bounded disk work; they never touch the VFS or
/// perform package discovery directly. The watcher is held by
/// [`run_connection`] for the lifetime of the session.
struct FallbackWatcher {
    watchers:  Vec<PollWatcher>,
    scheduler: MutationScheduler,
}

impl FallbackWatcher {
    fn new(
        state: &ServerState,
        executor: &WorkExecutor,
    ) -> Result<Option<Self>, Box<dyn Error + Send + Sync>> {
        let Some(initialization) = state.initialization() else {
            return Ok(None)
        };
        if initialization.dynamic_file_watching {
            return Ok(None);
        }
        let Some(scheduler) = executor.mutation_scheduler() else {
            return Ok(None);
        };
        let mut watcher = Self {
            watchers: Vec::new(),
            scheduler,
        };
        let roots = initialization
            .workspace_roots
            .iter()
            .filter_map(document_id_path)
            .collect::<Vec<_>>();
        watcher.update_roots(&roots)?;
        // Keep an empty fallback watcher alive.  A client may start with no
        // workspace folders and add one later; dropping the sender here
        // would make dynamic folder updates impossible for a non-dynamic
        // client.
        Ok(Some(watcher))
    }

    /// Replace recursive subscriptions transactionally.
    fn update_roots(&mut self, roots: &[PathBuf]) -> Result<(), Box<dyn Error + Send + Sync>> {
        let mut normalized = roots
            .iter()
            .filter_map(|root| {
                let canonical = std::fs::canonicalize(root).ok()?;
                canonical.is_dir().then_some(canonical)
            })
            .collect::<Vec<_>>();
        normalized.sort();
        normalized.dedup();

        let mut watchers = Vec::with_capacity(normalized.len());
        for root in normalized {
            let scheduler = self.scheduler.clone();
            let mut watcher = PollWatcher::new(
                move |event: notify::Result<notify::Event>| {
                    if let Ok(event) = event {
                        let event_kind = disk_change_kind(&event.kind);
                        for path in event.paths {
                            if is_watched_source(&path) {
                                // Some backends report an unlink/rename as a
                                // generic modification. The path's current
                                // existence is the authoritative discriminator
                                // for watcher invalidation, especially for a
                                // manifest disappearing between callbacks.
                                let kind = if !path.exists() {
                                    Some(DiskChangeKind::Deleted)
                                } else {
                                    event_kind
                                };
                                if let Some(kind) = kind {
                                    queue_disk_event(&scheduler, path, kind);
                                }
                            }
                        }
                    }
                },
                Config::default().with_poll_interval(std::time::Duration::from_millis(100)),
            )?;
            watcher.watch(&root, RecursiveMode::Recursive)?;
            watchers.push(watcher);
        }
        // All watcher construction above succeeded.  Dropping the old
        // subscriptions only after that point prevents a transient failed
        // folder update from losing the previous watch set.
        self.watchers = watchers;
        Ok(())
    }
}

fn is_watched_source(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("nss"))
        || path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case(nwpkg::PROJECT_MANIFEST_FILENAME)
                    || name.eq_ignore_ascii_case(nwpkg::PACKAGE_LOCK_FILENAME)
            })
}

fn disk_change_kind(kind: &EventKind) -> Option<DiskChangeKind> {
    match kind {
        EventKind::Create(_) => Some(DiskChangeKind::Created),
        EventKind::Modify(_) => Some(DiskChangeKind::Changed),
        EventKind::Remove(_) => Some(DiskChangeKind::Deleted),
        EventKind::Any | EventKind::Access(_) | EventKind::Other => None,
    }
}

fn queue_disk_event(scheduler: &MutationScheduler, path: PathBuf, kind: DiskChangeKind) {
    let Some(uri) = Url::from_file_path(&path).ok() else {
        return;
    };
    let _ = scheduler.try_send(
        NotificationWork::DiskChanged {
            document: DocumentId::new(uri.to_string()),
            path,
            kind,
        },
        CancellationToken::default(),
    );
}

fn worker_loop(
    receiver: Arc<RequestQueue>,
    state: ServerState,
    output: Sender<Message>,
    stopping: Arc<std::sync::atomic::AtomicBool>,
    barrier: MutationBarrier,
) {
    while let Some(work) = receiver.pop(&stopping) {
        match work {
            Work::Request {
                request,
                token,
                ticket,
                barrier: mutation_barrier,
                ..
            } => run_request_work(
                &state,
                &output,
                request,
                token,
                ticket,
                mutation_barrier,
                &barrier,
            ),
            Work::Notification {
                ..
            } => unreachable!("request worker received mutation work"),
        }
    }
}

fn mutation_worker_loop(
    receiver: Receiver<Work>,
    state: ServerState,
    output: Sender<Message>,
    stopping: Arc<std::sync::atomic::AtomicBool>,
    barrier: MutationBarrier,
) {
    while !stopping.load(std::sync::atomic::Ordering::Acquire) {
        let work = match receiver.recv_timeout(std::time::Duration::from_millis(25)) {
            Ok(work) => work,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let Work::Notification {
            work,
            completion,
            cancellation,
            sequence,
        } = work
        else {
            unreachable!("mutation worker received request work");
        };
        let result = run_notification_work_at(&state, &output, work, &cancellation, Some(sequence));
        let _ = completion.send(result);
        state.complete_mutation(sequence);
        barrier.complete(sequence);
    }
}

fn run_request_work(
    state: &ServerState,
    output: &Sender<Message>,
    request: Request,
    token: CancellationToken,
    ticket: u64,
    mutation_barrier: u64,
    barrier: &MutationBarrier,
) {
    if !barrier.wait(mutation_barrier, &token) {
        token.cancel();
    }
    let request_generation = state.database.snapshot().generation();
    run_request_work_with_generation(state, output, request, token, ticket, request_generation);
}

fn run_request_work_with_generation(
    state: &ServerState,
    output: &Sender<Message>,
    request: Request,
    token: CancellationToken,
    ticket: u64,
    request_generation: u64,
) {
    let request_id = request.id.clone();
    let response = dispatch_request_with_ticket(state, &request, &token, ticket);
    let canceled = token.is_canceled();
    state.remove_request(&request_id, ticket);
    let stale = state.database.snapshot().generation() != request_generation;
    let response = if canceled {
        Response::new_err(request_id, -32800, "request canceled".to_owned())
    } else if stale {
        Response::new_err(
            request_id,
            -32801,
            "analysis changed while request was running".to_owned(),
        )
    } else {
        response
    };
    if !state
        .shutting_down
        .load(std::sync::atomic::Ordering::Acquire)
        || canceled
        || stale
    {
        let _ = output.send(Message::Response(response));
    }
}

fn run_notification_work_at(
    state: &ServerState,
    output: &Sender<Message>,
    work: NotificationWork,
    cancellation: &CancellationToken,
    sequence: Option<u64>,
) -> Result<(), String> {
    let scope = work.scope();
    let publish_diagnostics = || {
        sequence.is_none_or(|sequence| {
            state.mutation_is_current(&scope, sequence) && state.mutation_is_latest(sequence)
        })
    };
    match work {
        NotificationWork::Open(document) => {
            let id = document.id.clone();
            state
                .database
                .open(document, cancellation)
                .map_err(|error| error.to_string())?;
            state.open_document(id);
            if publish_diagnostics() {
                publish_open_diagnostics(state, output, cancellation)
            } else {
                Ok(())
            }
        }
        NotificationWork::Change(update) => {
            state
                .database
                .change(update, cancellation)
                .map_err(|error| error.to_string())?;
            if publish_diagnostics() {
                publish_open_diagnostics(state, output, cancellation)
            } else {
                Ok(())
            }
        }
        NotificationWork::Close(document) => {
            let close_result = state
                .database
                .close(&document, cancellation)
                .map_err(|error| error.to_string());
            // The protocol-level close is terminal for this document even if
            // an adapter reports an internal cleanup error.  Drop server
            // caches and publish an empty diagnostic set when this remains the
            // latest mutation for the document. A later open/change must not
            // be followed by a stale clear notification.
            state.close_document(&document);
            let clear_result = if publish_diagnostics() {
                output
                    .send(Message::Notification(
                        clear_diagnostics(&document).map_err(|error| error.to_string())?,
                    ))
                    .map_err(|error| error.to_string())
            } else {
                Ok(())
            };
            close_result.and(clear_result)
        }
        NotificationWork::DiskChanged {
            document,
            path,
            kind,
        } => {
            // Normalize once more on the worker side.  A callback can enqueue
            // a create/modify event immediately before the file is removed;
            // processing the final filesystem state avoids attempting to read
            // a vanished manifest and losing the ownership transition.
            let kind = if kind != DiskChangeKind::Deleted && !path.exists() {
                DiskChangeKind::Deleted
            } else {
                kind
            };
            state
                .database
                .disk_event(&document, &path, kind, cancellation)
                .map_err(|error| error.to_string())?;
            if publish_diagnostics() {
                publish_open_diagnostics(state, output, cancellation)
            } else {
                Ok(())
            }
        }
        NotificationWork::WorkspaceFolders {
            change,
            progress_token,
        } => {
            // Keep the same immutable change value for lifecycle state and
            // the authoritative analysis adapter.  The adapter applies the
            // project transaction first; only a successful transaction may
            // replace watcher subscriptions or the server's root snapshot.
            let lifecycle_change = change.clone();
            let analysis_result = state
                .database
                .workspace_folders_changed(change, cancellation)
                .map_err(|error| error.to_string());
            let lifecycle_result = if analysis_result.is_ok() {
                state.apply_workspace_folder_change(&lifecycle_change)
            } else {
                Ok(())
            };
            let result = analysis_result.clone().and(lifecycle_result);
            let send_result = if let Some(progress_token) = progress_token {
                let end = progress_end(
                    &progress_token,
                    result.is_ok() && !cancellation.is_canceled(),
                )
                .map_err(|error| error.to_string());
                state.remove_progress(&progress_token);
                end.and_then(|end| {
                    output
                        .send(Message::Notification(end))
                        .map_err(|error| error.to_string())
                })
            } else {
                Ok(())
            };
            // A watcher registration failure must not suppress diagnostics
            // for a project transaction that already committed.
            if analysis_result.is_ok() && publish_diagnostics() {
                publish_open_diagnostics(state, output, cancellation)?;
            }
            result.and(send_result)
        }
    }
}

fn publish_open_diagnostics(
    state: &ServerState,
    output: &Sender<Message>,
    cancellation: &CancellationToken,
) -> Result<(), String> {
    let snapshot = state.database.snapshot();
    for document in state.open_documents() {
        if cancellation.is_canceled() {
            return Err("analysis operation cancelled".to_owned());
        }
        let notification = publish_diagnostics(snapshot.clone(), &document, cancellation)
            .map_err(|error| error.to_string())?;
        output
            .send(Message::Notification(notification))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn clear_diagnostics(document: &DocumentId) -> Result<Notification, Box<dyn Error + Send + Sync>> {
    let params = lsp::PublishDiagnosticsParams::new(parse_uri(document)?, None, Vec::new());
    Ok(Notification {
        method: lsp::LspNotificationMethod::TextDocumentPublishDiagnostics.to_string(),
        params: serde_json::to_value(params)?,
    })
}

/// Drive a server over an existing connection.
pub fn run_connection(
    connection: Connection,
    state: ServerState,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let (initialize_id, initialize_params) = connection.initialize_start()?;
    let initialize: lsp::InitializeParams = serde_json::from_value(initialize_params)?;
    let initialization = initialization_from_lsp(&initialize)?;
    if let Some(options) = initialize.initialization_options.as_ref() {
        state.set_configuration(options);
    }
    state
        .database
        .initialize(&initialization)
        .map_err(ide_error)?;
    state.set_initialization(initialization);
    let initialize_result = initialize_result(state.capabilities())?;
    connection.initialize_finish(initialize_id, initialize_result)?;
    // `initialize_finish` consumes the client's `initialized` notification,
    // so dynamic registration must happen immediately after it returns.
    register_watched_files(&state, &connection.sender)?;
    let executor = WorkExecutor::new(&state, &connection.sender)?;
    let fallback_watcher = FallbackWatcher::new(&state, &executor)?;
    state.install_fallback_watcher(fallback_watcher);
    let mut shutdown_seen = false;

    for message in connection.receiver.iter() {
        match message {
            Message::Request(request) => {
                if request.method == lsp::LspRequestMethod::Shutdown.to_string() {
                    state
                        .shutting_down
                        .store(true, std::sync::atomic::Ordering::Release);
                    shutdown_seen = true;
                    state.cancel_requests();
                    let response = Response::new_ok(request.id, Value::Null);
                    connection.sender.send(Message::Response(response))?;
                    continue;
                }
                if state
                    .shutting_down
                    .load(std::sync::atomic::Ordering::Acquire)
                {
                    connection.sender.send(Message::Response(Response::new_err(
                        request.id,
                        -32600,
                        "server is shutting down".to_owned(),
                    )))?;
                    continue;
                }
                let token = CancellationToken::default();
                let request_id = request.id.clone();
                let supersession_key = request_supersession_key(&request);
                let ticket = state.prepare_request(
                    request_id.clone(),
                    token.clone(),
                    supersession_key.clone(),
                );
                let barrier = executor.current_barrier();
                match executor.try_request(
                    request.clone(),
                    token,
                    ticket,
                    barrier,
                    supersession_key,
                ) {
                    Ok(()) => {}
                    Err(QueueError::Full) => {
                        state.remove_request(&request_id, ticket);
                        connection.sender.send(Message::Response(Response::new_err(
                            request.id,
                            -32001,
                            "nwlsp request queue is full".to_owned(),
                        )))?;
                    }
                    Err(QueueError::Closed) => {
                        state.remove_request(&request_id, ticket);
                        connection.sender.send(Message::Response(Response::new_err(
                            request.id,
                            -32002,
                            "nwlsp worker pool is closed".to_owned(),
                        )))?;
                    }
                }
            }
            Message::Notification(notification) => {
                if notification.method == lsp::LspNotificationMethod::Exit.to_string() {
                    state.cancel_requests();
                    break;
                }
                if notification.method == lsp::LspNotificationMethod::CancelRequest.to_string() {
                    cancel_request(&state, &notification);
                    continue;
                }
                if notification.method
                    == lsp::LspNotificationMethod::WindowWorkDoneProgressCancel.to_string()
                {
                    cancel_progress(&state, &notification);
                    continue;
                }
                if state
                    .shutting_down
                    .load(std::sync::atomic::Ordering::Acquire)
                {
                    continue;
                }
                dispatch_notification(&state, &executor, &connection.sender, &notification)?;
            }
            Message::Response(_) => {}
        }
    }
    // Remove the watcher from every worker-visible state clone before
    // joining the executor.  This releases its sender and prevents a
    // callback-owned channel clone from extending worker shutdown.
    state.clear_fallback_watcher();
    drop(executor);
    if shutdown_seen {
        Ok(())
    } else {
        Err("LSP exit received before shutdown".into())
    }
}

fn cancel_request(state: &ServerState, notification: &Notification) {
    let Ok(params) = serde_json::from_value::<lsp::CancelParams>(notification.params.clone())
    else {
        return
    };
    let Ok(id_value) = serde_json::to_value(params.id) else {
        return
    };
    let Ok(id) = serde_json::from_value::<RequestId>(id_value) else {
        return
    };
    if let Some(token) = state.request_token(&id) {
        token.cancel();
    }
}

fn request_supersession_key(request: &Request) -> Option<RequestSupersessionKey> {
    let method = lsp::LspRequestMethod::from(request.method.as_str());
    let supersedable = matches!(
        method,
        lsp::LspRequestMethod::TextDocumentCompletion
            | lsp::LspRequestMethod::TextDocumentSignatureHelp
            | lsp::LspRequestMethod::TextDocumentHover
            | lsp::LspRequestMethod::TextDocumentDeclaration
            | lsp::LspRequestMethod::TextDocumentDefinition
            | lsp::LspRequestMethod::TextDocumentImplementation
            | lsp::LspRequestMethod::TextDocumentTypeDefinition
            | lsp::LspRequestMethod::TextDocumentReferences
            | lsp::LspRequestMethod::TextDocumentDocumentHighlight
            | lsp::LspRequestMethod::TextDocumentPrepareCallHierarchy
            | lsp::LspRequestMethod::TextDocumentSemanticTokensFull
            | lsp::LspRequestMethod::TextDocumentSemanticTokensRange
            | lsp::LspRequestMethod::TextDocumentSemanticTokensFullDelta
            | lsp::LspRequestMethod::TextDocumentInlayHint
            | lsp::LspRequestMethod::TextDocumentFoldingRange
            | lsp::LspRequestMethod::TextDocumentSelectionRange
    );
    if !supersedable {
        return None;
    }
    let document = request
        .params
        .get("textDocument")
        .and_then(|text_document| text_document.get("uri"))
        .and_then(Value::as_str)
        .map(DocumentId::new)?;
    Some(RequestSupersessionKey {
        method: request.method.clone(),
        document,
    })
}

fn cancel_progress(state: &ServerState, notification: &Notification) {
    let Ok(params) =
        serde_json::from_value::<lsp::WorkDoneProgressCancelParams>(notification.params.clone())
    else {
        return;
    };
    let token = match params.token {
        lsp::ProgressToken::String(token) => token,
        lsp::ProgressToken::Int(token) => token.to_string(),
    };
    state.cancel_progress(&token);
}

fn dispatch_notification(
    state: &ServerState,
    executor: &WorkExecutor,
    output: &Sender<Message>,
    notification: &Notification,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    match lsp::LspNotificationMethod::from(notification.method.as_str()) {
        lsp::LspNotificationMethod::TextDocumentDidOpen => {
            let params: lsp::DidOpenTextDocumentParams =
                serde_json::from_value(notification.params.clone())?;
            let document = params.text_document;
            executor.notification_async(
                NotificationWork::Open(Document {
                    id:      DocumentId::new(document.uri.to_string()),
                    version: i64::from(document.version),
                    text:    document.text,
                }),
                CancellationToken::default(),
            )?;
        }
        lsp::LspNotificationMethod::TextDocumentDidChange => {
            let params: lsp::DidChangeTextDocumentParams =
                serde_json::from_value(notification.params.clone())?;
            let id = DocumentId::new(
                params
                    .text_document
                    .text_document_identifier
                    .uri
                    .to_string(),
            );
            let changes = params
                .content_changes
                .into_iter()
                .map(content_change)
                .collect::<Vec<_>>();
            executor.notification_async(
                NotificationWork::Change(DocumentUpdate {
                    id,
                    version: i64::from(params.text_document.version),
                    changes,
                }),
                CancellationToken::default(),
            )?;
        }
        lsp::LspNotificationMethod::TextDocumentDidClose => {
            let params: lsp::DidCloseTextDocumentParams =
                serde_json::from_value(notification.params.clone())?;
            executor.notification_async(
                NotificationWork::Close(DocumentId::new(params.text_document.uri.to_string())),
                CancellationToken::default(),
            )?;
        }
        lsp::LspNotificationMethod::WorkspaceDidChangeWatchedFiles => {
            let params: lsp::DidChangeWatchedFilesParams =
                serde_json::from_value(notification.params.clone())?;
            for event in params.changes {
                let Some(path) = event.uri.to_file_path().ok() else {
                    continue;
                };
                if is_watched_source(&path) {
                    let kind = match event.kind {
                        lsp::FileChangeType::Created => DiskChangeKind::Created,
                        lsp::FileChangeType::Changed => DiskChangeKind::Changed,
                        lsp::FileChangeType::Deleted => DiskChangeKind::Deleted,
                        lsp::FileChangeType::Custom(_) => continue,
                    };
                    executor.notification_async(
                        NotificationWork::DiskChanged {
                            document: DocumentId::new(event.uri.to_string()),
                            path,
                            kind,
                        },
                        CancellationToken::default(),
                    )?;
                }
            }
        }
        lsp::LspNotificationMethod::WorkspaceDidChangeWorkspaceFolders => {
            let params: lsp::DidChangeWorkspaceFoldersParams =
                serde_json::from_value(notification.params.clone())?;
            let change = WorkspaceFolderChange {
                added:   params
                    .event
                    .added
                    .into_iter()
                    .map(|folder| WorkspaceFolder {
                        uri:  DocumentId::new(folder.uri.to_string()),
                        name: folder.name,
                    })
                    .collect(),
                removed: params
                    .event
                    .removed
                    .into_iter()
                    .map(|folder| DocumentId::new(folder.uri.to_string()))
                    .collect(),
            };
            let progress_token = state
                .initialization()
                .filter(|initialization| initialization.work_done_progress)
                .map(|_| state.next_progress_token());
            let cancellation = CancellationToken::default();
            if let Some(token) = progress_token.as_deref() {
                state.register_progress(token.to_owned(), cancellation.clone());
                output.send(Message::Notification(progress_begin(token)?))?;
            }
            let work = NotificationWork::WorkspaceFolders {
                change,
                progress_token: progress_token.clone(),
            };
            if let Err(error) = executor.notification_async(work, cancellation) {
                if let Some(token) = progress_token {
                    state.remove_progress(&token);
                    let _ = output.send(Message::Notification(progress_end(&token, false)?));
                }
                return Err(error);
            }
        }
        lsp::LspNotificationMethod::WorkspaceDidChangeConfiguration => {
            let params: lsp::DidChangeConfigurationParams =
                serde_json::from_value(notification.params.clone())?;
            state.set_configuration(&params.settings);
        }
        lsp::LspNotificationMethod::Initialized
        | lsp::LspNotificationMethod::TextDocumentDidSave
        | lsp::LspNotificationMethod::Custom(_) => {}
        _ => {}
    }
    Ok(())
}

fn initialization_from_lsp(
    initialize: &lsp::InitializeParams,
) -> Result<Initialization, Box<dyn Error + Send + Sync>> {
    let mut workspace_roots = Vec::new();
    let has_workspace_folders = if let Some(folders) = &initialize
        .workspace_folders_initialize_params
        .workspace_folders
    {
        if let lsp::WorkspaceFolders::WorkspaceFolderList(folders) = folders {
            workspace_roots.extend(
                folders
                    .iter()
                    .map(|folder| DocumentId::new(folder.uri.to_string())),
            );
        }
        !workspace_roots.is_empty()
    } else {
        false
    };
    if !has_workspace_folders && let Some(root_uri) = deprecated_root_uri(initialize) {
        workspace_roots.push(DocumentId::new(root_uri.to_string()));
    }

    let position_encoding = initialize
        .capabilities
        .general
        .as_ref()
        .and_then(|general| general.position_encodings.as_ref())
        .map_or(
            Ok::<PositionEncoding, Box<dyn Error + Send + Sync>>(PositionEncoding::Utf16),
            |encodings| {
                if encodings
                    .iter()
                    .any(|encoding| matches!(encoding, lsp::PositionEncodingKind::UTF16))
                {
                    Ok(PositionEncoding::Utf16)
                } else {
                    Err("nwlsp requires a client that supports UTF-16 positions".into())
                }
            },
        )?;
    let dynamic_file_watching = initialize
        .capabilities
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.did_change_watched_files.as_ref())
        .and_then(|watched| watched.dynamic_registration)
        .unwrap_or(false);
    let work_done_progress = initialize
        .capabilities
        .window
        .as_ref()
        .and_then(|window| window.work_done_progress)
        .unwrap_or(false);
    Ok(Initialization {
        workspace_roots,
        position_encoding,
        dynamic_file_watching,
        work_done_progress,
    })
}

#[allow(deprecated)]
fn deprecated_root_uri(initialize: &lsp::InitializeParams) -> Option<lsp::Uri> {
    initialize.root_uri.clone()
}

fn register_watched_files(
    state: &ServerState,
    output: &Sender<Message>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let Some(initialization) = state.initialization() else {
        return Ok(())
    };
    if !initialization.dynamic_file_watching
        || state
            .watches_registered
            .swap(true, std::sync::atomic::Ordering::AcqRel)
    {
        return Ok(())
    }
    let options = lsp::DidChangeWatchedFilesRegistrationOptions::new(vec![
        lsp::FileSystemWatcher::new(
            "**/*.nss".to_owned().into(),
            Some(lsp::WatchKind::Create | lsp::WatchKind::Change | lsp::WatchKind::Delete),
        ),
        lsp::FileSystemWatcher::new(
            "**/nwpkg.toml".to_owned().into(),
            Some(lsp::WatchKind::Create | lsp::WatchKind::Change | lsp::WatchKind::Delete),
        ),
        lsp::FileSystemWatcher::new(
            "**/nwpkg.lock".to_owned().into(),
            Some(lsp::WatchKind::Create | lsp::WatchKind::Change | lsp::WatchKind::Delete),
        ),
    ]);
    let registration = lsp::Registration::new(
        "nwlsp-source-files".to_owned(),
        lsp::LspNotificationMethod::WorkspaceDidChangeWatchedFiles.to_string(),
        Some(serde_json::to_value(options)?),
    );
    let params = lsp::RegistrationParams::new(vec![registration]);
    output.send(Message::Request(Request {
        id:     RequestId::from("nwlsp-register-source-files".to_owned()),
        method: lsp::LspRequestMethod::ClientRegisterCapability.to_string(),
        params: serde_json::to_value(params)?,
    }))?;
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
fn dispatch_request(
    state: &ServerState,
    request: &Request,
    cancellation: &CancellationToken,
) -> Response {
    let result = dispatch_request_result(state, request, cancellation, None);
    match result {
        Ok(value) => Response::new_ok(request.id.clone(), value),
        Err(error) => Response::new_err(request.id.clone(), error.code, error.message),
    }
}

fn dispatch_request_with_ticket(
    state: &ServerState,
    request: &Request,
    cancellation: &CancellationToken,
    ticket: u64,
) -> Response {
    let result = dispatch_request_result(
        state,
        request,
        cancellation,
        Some((request.id.clone(), ticket)),
    );
    match result {
        Ok(value) => Response::new_ok(request.id.clone(), value),
        Err(error) => Response::new_err(request.id.clone(), error.code, error.message),
    }
}

fn dispatch_request_result(
    state: &ServerState,
    request: &Request,
    cancellation: &CancellationToken,
    request_guard: Option<(RequestId, u64)>,
) -> Result<Value, RequestError> {
    if let Some(document) = request_document_id(request)
        && manifest::is_manifest_document(&document)
    {
        return dispatch_manifest_request(state, request, &document, cancellation);
    }
    let snapshot = state.database.snapshot();
    if cancellation.is_canceled() {
        return Err(RequestError::canceled());
    }
    match lsp::LspRequestMethod::from(request.method.as_str()) {
        lsp::LspRequestMethod::TextDocumentCompletion => {
            let params: lsp::CompletionParams = parse(request)?;
            let (document, position) = position_params(&params.text_document_position_params);
            let items = snapshot
                .completion(&document, position, cancellation)
                .map_err(RequestError::from)?;
            let items = items
                .iter()
                .map(completion_json)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(items))
        }
        lsp::LspRequestMethod::CompletionItemResolve => {
            if !snapshot.capabilities().completion_resolve {
                return Err(RequestError::method_not_found(request.method.as_str()));
            }
            let item: lsp::CompletionItem = parse(request)?;
            let completion = completion_from_lsp(item)?;
            let resolved = snapshot
                .resolve_completion(&completion, cancellation)
                .map_err(RequestError::from)?;
            resolved.map_or(Ok(Value::Null), |completion| completion_json(&completion))
        }
        lsp::LspRequestMethod::WorkspaceSymbolResolve => {
            if !snapshot.capabilities().workspace_symbol_resolve {
                return Err(RequestError::method_not_found(request.method.as_str()));
            }
            let symbol: lsp::WorkspaceSymbol = parse(request)?;
            let symbol = workspace_symbol_from_lsp(symbol)?;
            let resolved = snapshot
                .resolve_workspace_symbol(&symbol, cancellation)
                .map_err(RequestError::from)?;
            resolved.map_or(Ok(Value::Null), |symbol| workspace_symbol_json(&symbol))
        }
        lsp::LspRequestMethod::TextDocumentPrepareRename => {
            if !snapshot.capabilities().prepare_rename {
                return Err(RequestError::method_not_found(request.method.as_str()));
            }
            let params: lsp::PrepareRenameParams = parse(request)?;
            let (document, position) = position_params(&params.text_document_position_params);
            let prepared = snapshot
                .prepare_rename(&document, position, cancellation)
                .map_err(RequestError::from)?;
            prepared.map_or(Ok(Value::Null), |prepared| {
                rename_preparation_json(&prepared)
            })
        }
        lsp::LspRequestMethod::TextDocumentSignatureHelp => {
            let params: lsp::SignatureHelpParams = parse(request)?;
            let (document, position) = position_params(&params.text_document_position_params);
            let result = snapshot
                .signature_help(&document, position, cancellation)
                .map_err(RequestError::from)?;
            Ok(result.map_or(Value::Null, |signature| signature_json(&signature)))
        }
        lsp::LspRequestMethod::TextDocumentHover => {
            let params: lsp::HoverParams = parse(request)?;
            let (document, position) = position_params(&params.text_document_position_params);
            let result = snapshot
                .hover(&document, position, cancellation)
                .map_err(RequestError::from)?;
            Ok(result.map_or(Value::Null, |hover| hover_json(&hover)))
        }
        lsp::LspRequestMethod::TextDocumentDeclaration => position_locations(
            request,
            snapshot.as_ref(),
            cancellation,
            |snapshot, document, position, cancellation| {
                snapshot.declarations(document, position, cancellation)
            },
        ),
        lsp::LspRequestMethod::TextDocumentDefinition => position_locations(
            request,
            snapshot.as_ref(),
            cancellation,
            |snapshot, document, position, cancellation| {
                snapshot.definitions(document, position, cancellation)
            },
        ),
        lsp::LspRequestMethod::TextDocumentImplementation => position_locations(
            request,
            snapshot.as_ref(),
            cancellation,
            |snapshot, document, position, cancellation| {
                snapshot.implementations(document, position, cancellation)
            },
        ),
        lsp::LspRequestMethod::TextDocumentTypeDefinition => position_locations(
            request,
            snapshot.as_ref(),
            cancellation,
            |snapshot, document, position, cancellation| {
                snapshot.type_definitions(document, position, cancellation)
            },
        ),
        lsp::LspRequestMethod::TextDocumentReferences => {
            let params: lsp::ReferenceParams = parse(request)?;
            let (document, position) = position_params(&params.text_document_position_params);
            let locations = snapshot
                .references(
                    &document,
                    position,
                    params.context.include_declaration,
                    cancellation,
                )
                .map_err(RequestError::from)?;
            to_value(locations.iter().map(location_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::TextDocumentDocumentHighlight => {
            let params: lsp::DocumentHighlightParams = parse(request)?;
            let (document, position) = position_params(&params.text_document_position_params);
            let ranges = snapshot
                .document_highlights(&document, position, cancellation)
                .map_err(RequestError::from)?;
            to_value(
                ranges
                    .iter()
                    .map(|range| json!({ "range": range_json(range) }))
                    .collect::<Vec<_>>(),
            )
        }
        lsp::LspRequestMethod::TextDocumentRename => {
            let params: lsp::RenameParams = parse(request)?;
            let document = DocumentId::new(
                params
                    .text_document_position_params
                    .text_document
                    .uri
                    .to_string(),
            );
            let edits = snapshot
                .rename(
                    &document,
                    into_position(params.text_document_position_params.position),
                    &params.new_name,
                    cancellation,
                )
                .map_err(RequestError::from)?;
            Ok(
                json!({ "changes": edits.into_iter().map(|(document, edits)| (document.0, Value::Array(edits.iter().map(text_edit_json).collect::<Vec<_>>()))).collect::<serde_json::Map<_, _>>() }),
            )
        }
        lsp::LspRequestMethod::TextDocumentDocumentSymbol => {
            let params: lsp::DocumentSymbolParams = parse(request)?;
            let document = DocumentId::new(params.text_document.uri.to_string());
            let symbols = snapshot
                .document_symbols(&document, cancellation)
                .map_err(RequestError::from)?;
            to_value(symbols.iter().map(symbol_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::WorkspaceSymbol => {
            let params: lsp::WorkspaceSymbolParams = parse(request)?;
            let symbols = snapshot
                .workspace_symbols(&params.query, cancellation)
                .map_err(RequestError::from)?;
            let symbols = symbols
                .iter()
                .map(workspace_symbol_json)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(symbols))
        }
        lsp::LspRequestMethod::TextDocumentDocumentLink => {
            let params: lsp::DocumentLinkParams = parse(request)?;
            let document = DocumentId::new(params.text_document.uri.to_string());
            let links = snapshot
                .document_links(&document, cancellation)
                .map_err(RequestError::from)?;
            to_value(links.iter().map(document_link_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::TextDocumentCodeLens => {
            let params: lsp::CodeLensParams = parse(request)?;
            let document = DocumentId::new(params.text_document.uri.to_string());
            let lenses = snapshot
                .code_lens(&document, cancellation)
                .map_err(RequestError::from)?;
            to_value(lenses.iter().map(code_lens_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::WorkspaceExecuteCommand => {
            if !snapshot.capabilities().code_lens {
                return Err(RequestError::method_not_found(request.method.as_str()));
            }
            let params: lsp::ExecuteCommandParams = parse(request)?;
            let arguments = params
                .arguments
                .unwrap_or_default()
                .into_iter()
                .map(|argument| {
                    argument.as_str().map(str::to_owned).ok_or_else(|| {
                        RequestError::invalid("nwlsp commands accept only opaque string arguments")
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let result = snapshot
                .execute_command(&params.command, &arguments, cancellation)
                .map_err(RequestError::from)?;
            match result {
                None => Ok(Value::Null),
                Some(CommandResult::Locations(locations)) => {
                    to_value(locations.iter().map(location_json).collect::<Vec<_>>())
                }
            }
        }
        lsp::LspRequestMethod::TextDocumentPrepareCallHierarchy => {
            let params: lsp::CallHierarchyPrepareParams = parse(request)?;
            let (document, position) = position_params(&params.text_document_position_params);
            let item = snapshot
                .call_hierarchy_prepare(&document, position, cancellation)
                .map_err(RequestError::from)?;
            let items = item
                .iter()
                .map(call_item_json)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(items))
        }
        lsp::LspRequestMethod::CallHierarchyIncomingCalls => {
            let params: lsp::CallHierarchyIncomingCallsParams = parse(request)?;
            let item = call_item_from_lsp(params.item)?;
            let calls = snapshot
                .call_hierarchy_incoming(&item, cancellation)
                .map_err(RequestError::from)?;
            let calls = calls
                .iter()
                .map(incoming_call_json)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(calls))
        }
        lsp::LspRequestMethod::CallHierarchyOutgoingCalls => {
            let params: lsp::CallHierarchyOutgoingCallsParams = parse(request)?;
            let item = call_item_from_lsp(params.item)?;
            let calls = snapshot
                .call_hierarchy_outgoing(&item, cancellation)
                .map_err(RequestError::from)?;
            let calls = calls
                .iter()
                .map(outgoing_call_json)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(calls))
        }
        lsp::LspRequestMethod::TextDocumentCodeAction => {
            let params: lsp::CodeActionParams = parse(request)?;
            let document = DocumentId::new(params.text_document.uri.to_string());
            let diagnostics = params
                .context
                .diagnostics
                .iter()
                .map(diagnostic_from_lsp)
                .collect::<Vec<_>>();
            let actions = snapshot
                .code_actions(&document, &diagnostics, cancellation)
                .map_err(RequestError::from)?;
            to_value(actions.iter().map(code_action_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::TextDocumentSemanticTokensFull => semantic_tokens(
            state,
            snapshot.as_ref(),
            request,
            cancellation,
            None,
            request_guard.clone(),
        ),
        lsp::LspRequestMethod::TextDocumentSemanticTokensRange => {
            let params: lsp::SemanticTokensRangeParams = parse(request)?;
            let document = DocumentId::new(params.text_document.uri.to_string());
            semantic_tokens_for_document(
                state,
                snapshot.as_ref(),
                request,
                cancellation,
                document,
                Some(into_range(params.range)),
                request_guard.clone(),
            )
        }
        lsp::LspRequestMethod::TextDocumentSemanticTokensFullDelta => semantic_tokens(
            state,
            snapshot.as_ref(),
            request,
            cancellation,
            Some(delta_document(request)?),
            request_guard.clone(),
        ),
        lsp::LspRequestMethod::TextDocumentInlayHint => {
            let params: lsp::InlayHintParams = parse(request)?;
            let document = DocumentId::new(params.text_document.uri.to_string());
            let configuration = state.configuration();
            let mut hints = snapshot
                .inlay_hints(&document, Some(into_range(params.range)), cancellation)
                .map_err(RequestError::from)?;
            hints.retain(|hint| match hint.kind {
                Some(InlayHintKind::Parameter) => match configuration.parameter_names {
                    ParameterNameHintMode::Off => false,
                    ParameterNameHintMode::Literals => hint.parameter_is_literal,
                    ParameterNameHintMode::All => true,
                },
                Some(InlayHintKind::Type) => configuration.enum_values,
                None => true,
            });
            to_value(hints.iter().map(inlay_hint_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::TextDocumentFoldingRange => {
            let params: lsp::FoldingRangeParams = parse(request)?;
            let document = DocumentId::new(params.text_document.uri.to_string());
            let ranges = snapshot
                .folding_ranges(&document, cancellation)
                .map_err(RequestError::from)?;
            to_value(ranges.iter().map(folding_range_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::TextDocumentSelectionRange => {
            let params: lsp::SelectionRangeParams = parse(request)?;
            let document = DocumentId::new(params.text_document.uri.to_string());
            let positions = params
                .positions
                .iter()
                .copied()
                .map(into_position)
                .collect::<Vec<_>>();
            let ranges = snapshot
                .selection_ranges(&document, &positions, cancellation)
                .map_err(RequestError::from)?;
            to_value(ranges.iter().map(selection_range_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::TextDocumentFormatting => {
            let params: lsp::DocumentFormattingParams = parse(request)?;
            let document = DocumentId::new(params.text_document.uri.to_string());
            let edits = snapshot
                .formatting(
                    &document,
                    None,
                    into_formatting_options(params.options),
                    cancellation,
                )
                .map_err(RequestError::from)?;
            to_value(edits.iter().map(text_edit_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::TextDocumentRangeFormatting => {
            let params: lsp::DocumentRangeFormattingParams = parse(request)?;
            let document = DocumentId::new(params.text_document.uri.to_string());
            let edits = snapshot
                .formatting(
                    &document,
                    Some(into_range(params.range)),
                    into_formatting_options(params.options),
                    cancellation,
                )
                .map_err(RequestError::from)?;
            to_value(edits.iter().map(text_edit_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::TextDocumentOnTypeFormatting => {
            let params: lsp::DocumentOnTypeFormattingParams = parse(request)?;
            let document = DocumentId::new(params.text_document.uri.to_string());
            let edits = snapshot
                .on_type_formatting(
                    &document,
                    into_position(params.position),
                    &params.ch,
                    into_formatting_options(params.options),
                    cancellation,
                )
                .map_err(RequestError::from)?;
            to_value(edits.iter().map(text_edit_json).collect::<Vec<_>>())
        }
        _ => Err(RequestError::method_not_found(&request.method)),
    }
}

fn request_document_id(request: &Request) -> Option<DocumentId> {
    request
        .params
        .get("textDocument")
        .and_then(|document| document.get("uri"))
        .and_then(Value::as_str)
        .map(DocumentId::new)
}

fn dispatch_manifest_request(
    state: &ServerState,
    request: &Request,
    document: &DocumentId,
    cancellation: &CancellationToken,
) -> Result<Value, RequestError> {
    let snapshot = state.database.snapshot();
    match lsp::LspRequestMethod::from(request.method.as_str()) {
        lsp::LspRequestMethod::TextDocumentCompletion => {
            let params: lsp::CompletionParams = parse(request)?;
            let (_, position) = position_params(&params.text_document_position_params);
            let completions = snapshot
                .manifest_completion(document, position, cancellation)
                .map_err(RequestError::from)?;
            completions
                .iter()
                .map(completion_json)
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array)
        }
        lsp::LspRequestMethod::TextDocumentHover => {
            let params: lsp::HoverParams = parse(request)?;
            let (_, position) = position_params(&params.text_document_position_params);
            snapshot
                .manifest_hover(document, position, cancellation)
                .map_err(RequestError::from)
                .map(|hover| hover.map_or(Value::Null, |hover| hover_json(&hover)))
        }
        lsp::LspRequestMethod::TextDocumentDefinition => {
            let params: lsp::DefinitionParams = parse(request)?;
            let (_, position) = position_params(&params.text_document_position_params);
            let locations = snapshot
                .manifest_definitions(document, position, cancellation)
                .map_err(RequestError::from)?;
            to_value(locations.iter().map(location_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::TextDocumentDocumentSymbol => {
            let symbols = snapshot
                .manifest_document_symbols(document, cancellation)
                .map_err(RequestError::from)?;
            to_value(symbols.iter().map(symbol_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::TextDocumentCodeAction => {
            let params: lsp::CodeActionParams = parse(request)?;
            let diagnostics = params
                .context
                .diagnostics
                .iter()
                .map(diagnostic_from_lsp)
                .collect::<Vec<_>>();
            let actions = snapshot
                .manifest_code_actions(document, &diagnostics, cancellation)
                .map_err(RequestError::from)?;
            to_value(actions.iter().map(code_action_json).collect::<Vec<_>>())
        }
        lsp::LspRequestMethod::TextDocumentSemanticTokensFull => Ok(json!({
            "resultId": format!("manifest:{}", document.as_str()),
            "data": []
        })),
        lsp::LspRequestMethod::TextDocumentSemanticTokensRange => Ok(json!({ "data": [] })),
        lsp::LspRequestMethod::TextDocumentSemanticTokensFullDelta => Ok(json!({
            "resultId": format!("manifest:{}", document.as_str()),
            "edits": []
        })),
        lsp::LspRequestMethod::TextDocumentPrepareRename
        | lsp::LspRequestMethod::TextDocumentRename => Ok(Value::Null),
        lsp::LspRequestMethod::TextDocumentDeclaration
        | lsp::LspRequestMethod::TextDocumentImplementation
        | lsp::LspRequestMethod::TextDocumentTypeDefinition
        | lsp::LspRequestMethod::TextDocumentReferences
        | lsp::LspRequestMethod::TextDocumentDocumentHighlight
        | lsp::LspRequestMethod::TextDocumentDocumentLink
        | lsp::LspRequestMethod::TextDocumentCodeLens
        | lsp::LspRequestMethod::TextDocumentInlayHint
        | lsp::LspRequestMethod::TextDocumentFoldingRange
        | lsp::LspRequestMethod::TextDocumentSelectionRange
        | lsp::LspRequestMethod::TextDocumentFormatting
        | lsp::LspRequestMethod::TextDocumentRangeFormatting
        | lsp::LspRequestMethod::TextDocumentOnTypeFormatting
        | lsp::LspRequestMethod::TextDocumentPrepareCallHierarchy => Ok(Value::Array(Vec::new())),
        lsp::LspRequestMethod::TextDocumentSignatureHelp => Ok(Value::Null),
        lsp::LspRequestMethod::CallHierarchyIncomingCalls
        | lsp::LspRequestMethod::CallHierarchyOutgoingCalls => Ok(Value::Array(Vec::new())),
        _ => Err(RequestError::method_not_found(&request.method)),
    }
}

fn position_locations<F>(
    request: &Request,
    snapshot: &dyn IdeSnapshot,
    cancellation: &CancellationToken,
    query: F,
) -> Result<Value, RequestError>
where
    F: FnOnce(
        &dyn IdeSnapshot,
        &DocumentId,
        Position,
        &CancellationToken,
    ) -> Result<Vec<Location>, IdeError>,
{
    let params: lsp::DefinitionParams = parse(request)?;
    let (document, position) = position_params(&params.text_document_position_params);
    let locations =
        query(snapshot, &document, position, cancellation).map_err(RequestError::from)?;
    to_value(locations.iter().map(location_json).collect::<Vec<_>>())
}

fn semantic_tokens(
    state: &ServerState,
    snapshot: &dyn IdeSnapshot,
    request: &Request,
    cancellation: &CancellationToken,
    delta_document: Option<DocumentId>,
    request_guard: Option<(RequestId, u64)>,
) -> Result<Value, RequestError> {
    let params: lsp::SemanticTokensParams = parse(request)?;
    let document =
        delta_document.unwrap_or_else(|| DocumentId::new(params.text_document.uri.to_string()));
    semantic_tokens_for_document(
        state,
        snapshot,
        request,
        cancellation,
        document,
        None,
        request_guard,
    )
}

fn delta_document(request: &Request) -> Result<DocumentId, RequestError> {
    let params: lsp::SemanticTokensDeltaParams = parse(request)?;
    Ok(DocumentId::new(params.text_document.uri.to_string()))
}

fn semantic_tokens_for_document(
    state: &ServerState,
    snapshot: &dyn IdeSnapshot,
    request: &Request,
    cancellation: &CancellationToken,
    document: DocumentId,
    range: Option<Range>,
    request_guard: Option<(RequestId, u64)>,
) -> Result<Value, RequestError> {
    let tokens = snapshot
        .semantic_tokens(&document, range, cancellation)
        .map_err(RequestError::from)?;
    let data = encode_semantic_tokens(&tokens);
    let result_id = format!("{}:{}", snapshot.generation(), document.0);
    if cancellation.is_canceled()
        || request_guard
            .as_ref()
            .is_some_and(|(request_id, ticket)| !state.request_is_current(request_id, *ticket))
    {
        return Err(RequestError::canceled());
    }
    // A range request has a different token stream and cannot be used as the
    // base for a subsequent full/delta exchange.  Keep the cache exclusively
    // for full results.
    if range.is_some() && !request.method.ends_with("/delta") {
        return Ok(json!({ "resultId": result_id, "data": data }));
    }
    let mut cache = state.token_cache.lock().map_err(|error| {
        RequestError::internal(format!("semantic token cache poisoned: {error}"))
    })?;
    if cancellation.is_canceled()
        || request_guard
            .as_ref()
            .is_some_and(|(request_id, ticket)| !state.request_is_current(request_id, *ticket))
    {
        return Err(RequestError::canceled());
    }
    if request.method.ends_with("/delta") {
        let previous: lsp::SemanticTokensDeltaParams = parse(request)?;
        let Some(old) = cache
            .get(&document)
            .filter(|old| old.result_id == previous.previous_result_id)
        else {
            return Err(RequestError::internal(
                "semantic token delta base is unavailable; request a full result",
            ));
        };
        let result = json!({ "resultId": result_id, "edits": [{ "start": 0, "deleteCount": old.data.len(), "data": data }] });
        cache.insert(
            document,
            TokenCache {
                result_id: result_id.clone(),
                data:      data.clone(),
            },
        );
        return Ok(result);
    }
    cache.insert(
        document,
        TokenCache {
            result_id: result_id.clone(),
            data:      data.clone(),
        },
    );
    Ok(json!({ "resultId": result_id, "data": data }))
}

fn encode_semantic_tokens(tokens: &[SemanticToken]) -> Vec<u32> {
    let mut previous_line = 0u32;
    let mut previous_start = 0u32;
    let mut data = Vec::with_capacity(tokens.len() * 5);
    for token in tokens {
        let Some(token_type) = SEMANTIC_TOKEN_TYPES
            .iter()
            .position(|kind| *kind == token.token_type)
            .and_then(|index| u32::try_from(index).ok())
        else {
            continue;
        };
        let line = token.range.start.line;
        let start = token.range.start.character;
        let delta_line = line.saturating_sub(previous_line);
        let delta_start = if delta_line == 0 {
            start.saturating_sub(previous_start)
        } else {
            start
        };
        previous_line = line;
        previous_start = start;
        data.extend([
            delta_line,
            delta_start,
            token.range.end.character.saturating_sub(start),
            token_type,
            0,
        ]);
    }
    data
}

fn publish_diagnostics(
    snapshot: Arc<dyn IdeSnapshot>,
    document: &DocumentId,
    cancellation: &CancellationToken,
) -> Result<Notification, Box<dyn Error + Send + Sync>> {
    let diagnostics = if manifest::is_manifest_document(document) {
        snapshot
            .manifest_diagnostics(document, cancellation)
            .map_err(ide_error)?
    } else {
        snapshot
            .diagnostics(document, cancellation)
            .map_err(ide_error)?
    };
    let uri = parse_uri(document)?;
    let diagnostics = diagnostics
        .iter()
        .map(diagnostic_to_lsp)
        .collect::<Result<Vec<_>, _>>()?;
    let params = lsp::PublishDiagnosticsParams::new(uri, None, diagnostics);
    Ok(Notification {
        method: lsp::LspNotificationMethod::TextDocumentPublishDiagnostics.to_string(),
        params: serde_json::to_value(params)?,
    })
}

fn progress_begin(token: &str) -> Result<Notification, serde_json::Error> {
    let value = lsp::WorkDoneProgressBegin::new(
        "Updating NWScript workspace".to_owned(),
        Some(true),
        Some("Rebuilding package and detached-file ownership".to_owned()),
        None,
    );
    let params = lsp::ProgressParams::new(
        lsp::ProgressToken::String(token.to_owned()),
        serde_json::to_value(value)?,
    );
    Ok(Notification {
        method: lsp::LspNotificationMethod::Progress.to_string(),
        params: serde_json::to_value(params)?,
    })
}

fn progress_end(token: &str, succeeded: bool) -> Result<Notification, serde_json::Error> {
    let value = lsp::WorkDoneProgressEnd::new(Some(if succeeded {
        "Workspace update complete".to_owned()
    } else {
        "Workspace update canceled".to_owned()
    }));
    let params = lsp::ProgressParams::new(
        lsp::ProgressToken::String(token.to_owned()),
        serde_json::to_value(value)?,
    );
    Ok(Notification {
        method: lsp::LspNotificationMethod::Progress.to_string(),
        params: serde_json::to_value(params)?,
    })
}

fn initialize_result(capabilities: IdeCapabilities) -> Result<Value, Box<dyn Error + Send + Sync>> {
    use_generated_protocol_contracts();
    let value = json!({ "capabilities": capabilities_json(capabilities), "serverInfo": { "name": "nwlsp", "version": env!("CARGO_PKG_VERSION") } });
    let typed: lsp::InitializeResult = serde_json::from_value(value)?;
    Ok(serde_json::to_value(typed)?)
}

fn use_generated_protocol_contracts() {
    fn request<R: lsp::Request>() {}
    fn notification<N: lsp::Notification>() {}
    request::<lsp::InitializeRequest>();
    request::<lsp::ShutdownRequest>();
    request::<lsp::CompletionRequest>();
    request::<lsp::CompletionResolveRequest>();
    request::<lsp::SignatureHelpRequest>();
    request::<lsp::HoverRequest>();
    request::<lsp::DefinitionRequest>();
    request::<lsp::DeclarationRequest>();
    request::<lsp::ImplementationRequest>();
    request::<lsp::TypeDefinitionRequest>();
    request::<lsp::ReferencesRequest>();
    request::<lsp::DocumentHighlightRequest>();
    request::<lsp::RenameRequest>();
    request::<lsp::DocumentSymbolRequest>();
    request::<lsp::WorkspaceSymbolRequest>();
    request::<lsp::WorkspaceSymbolResolveRequest>();
    request::<lsp::PrepareRenameRequest>();
    request::<lsp::DocumentLinkRequest>();
    request::<lsp::CodeLensRequest>();
    request::<lsp::ExecuteCommandRequest>();
    request::<lsp::CodeActionRequest>();
    request::<lsp::SemanticTokensRequest>();
    request::<lsp::SemanticTokensRangeRequest>();
    request::<lsp::SemanticTokensDeltaRequest>();
    request::<lsp::InlayHintRequest>();
    request::<lsp::FoldingRangeRequest>();
    request::<lsp::SelectionRangeRequest>();
    request::<lsp::DocumentFormattingRequest>();
    request::<lsp::DocumentRangeFormattingRequest>();
    request::<lsp::DocumentOnTypeFormattingRequest>();
    request::<lsp::CallHierarchyPrepareRequest>();
    request::<lsp::CallHierarchyIncomingCallsRequest>();
    request::<lsp::CallHierarchyOutgoingCallsRequest>();
    request::<lsp::RegistrationRequest>();
    request::<lsp::WorkDoneProgressCreateRequest>();
    notification::<lsp::DidOpenTextDocumentNotification>();
    notification::<lsp::DidChangeTextDocumentNotification>();
    notification::<lsp::DidCloseTextDocumentNotification>();
    notification::<lsp::DidSaveTextDocumentNotification>();
    notification::<lsp::DidChangeWatchedFilesNotification>();
    notification::<lsp::DidChangeWorkspaceFoldersNotification>();
    notification::<lsp::DidChangeConfigurationNotification>();
    notification::<lsp::InitializedNotification>();
    notification::<lsp::ExitNotification>();
    notification::<lsp::CancelNotification>();
    notification::<lsp::PublishDiagnosticsNotification>();
    notification::<lsp::ProgressNotification>();
    notification::<lsp::WorkDoneProgressCancelNotification>();
}

fn capabilities_json(capabilities: IdeCapabilities) -> Value {
    let mut value = serde_json::Map::new();
    value.insert("positionEncoding".to_owned(), json!("utf-16"));
    value.insert(
        "textDocumentSync".to_owned(),
        json!({ "openClose": true, "change": 2, "save": { "includeText": false } }),
    );
    if capabilities.workspace_folders {
        value.insert(
            "workspace".to_owned(),
            json!({
                "workspaceFolders": {
                    "supported": true,
                    "changeNotifications": true
                }
            }),
        );
    }
    if capabilities.completion {
        value.insert(
            "completionProvider".to_owned(),
            json!({ "resolveProvider": capabilities.completion_resolve, "triggerCharacters": [".", "#"] }),
        );
    }
    if capabilities.hover {
        value.insert("hoverProvider".to_owned(), json!(true));
    }
    if capabilities.signature_help {
        value.insert(
            "signatureHelpProvider".to_owned(),
            json!({ "triggerCharacters": ["(", ","] }),
        );
    }
    if capabilities.declaration {
        value.insert("declarationProvider".to_owned(), json!(true));
    }
    if capabilities.definition {
        value.insert("definitionProvider".to_owned(), json!(true));
    }
    if capabilities.implementation {
        value.insert("implementationProvider".to_owned(), json!(true));
    }
    if capabilities.type_definition {
        value.insert("typeDefinitionProvider".to_owned(), json!(true));
    }
    if capabilities.references {
        value.insert("referencesProvider".to_owned(), json!(true));
    }
    if capabilities.document_highlight {
        value.insert("documentHighlightProvider".to_owned(), json!(true));
    }
    if capabilities.document_symbols {
        value.insert("documentSymbolProvider".to_owned(), json!(true));
    }
    if capabilities.workspace_symbols {
        value.insert(
            "workspaceSymbolProvider".to_owned(),
            if capabilities.workspace_symbol_resolve {
                json!({ "resolveProvider": true })
            } else {
                json!(true)
            },
        );
    }
    if capabilities.document_links {
        value.insert(
            "documentLinkProvider".to_owned(),
            json!({ "resolveProvider": false }),
        );
    }
    if capabilities.code_lens {
        value.insert(
            "codeLensProvider".to_owned(),
            json!({ "resolveProvider": false }),
        );
    }
    if capabilities.code_actions {
        value.insert(
            "codeActionProvider".to_owned(),
            json!({ "codeActionKinds": ["quickfix", "source"] }),
        );
    }
    if capabilities.semantic_tokens {
        value.insert("semanticTokensProvider".to_owned(), json!({ "legend": { "tokenTypes": SEMANTIC_TOKEN_TYPES, "tokenModifiers": [] }, "range": true, "full": { "delta": true } }));
    }
    if capabilities.inlay_hints {
        value.insert("inlayHintProvider".to_owned(), json!(true));
    }
    if capabilities.folding_ranges {
        value.insert("foldingRangeProvider".to_owned(), json!(true));
    }
    if capabilities.selection_ranges {
        value.insert("selectionRangeProvider".to_owned(), json!(true));
    }
    if capabilities.formatting {
        value.insert("documentFormattingProvider".to_owned(), json!(true));
        value.insert("documentRangeFormattingProvider".to_owned(), json!(true));
    }
    if capabilities.on_type_formatting {
        value.insert(
            "documentOnTypeFormattingProvider".to_owned(),
            json!({ "firstTriggerCharacter": "}", "moreTriggerCharacter": ["{", ";"] }),
        );
    }
    if capabilities.rename {
        value.insert(
            "renameProvider".to_owned(),
            json!({ "prepareProvider": capabilities.prepare_rename }),
        );
    }
    if capabilities.call_hierarchy {
        value.insert("callHierarchyProvider".to_owned(), json!(true));
    }
    Value::Object(value)
}

fn parse<T: for<'de> Deserialize<'de>>(request: &Request) -> Result<T, RequestError> {
    serde_json::from_value(request.params.clone()).map_err(RequestError::parse)
}
fn to_value<T: serde::Serialize>(value: T) -> Result<Value, RequestError> {
    serde_json::to_value(value).map_err(|error| RequestError::internal(error.to_string()))
}
fn ide_error(error: IdeError) -> Box<dyn Error + Send + Sync> {
    Box::new(error)
}
fn parse_uri(document: &DocumentId) -> Result<lsp::Uri, Box<dyn Error + Send + Sync>> {
    document
        .0
        .parse()
        .map_err(|error| Box::new(error) as Box<dyn Error + Send + Sync>)
}
fn content_change(change: lsp::TextDocumentContentChangeEvent) -> ContentChange {
    match change {
        lsp::TextDocumentContentChangeEvent::TextDocumentContentChangePartial(change) => {
            ContentChange {
                range: Some(into_range(change.range)),
                text:  change.text,
            }
        }
        lsp::TextDocumentContentChangeEvent::TextDocumentContentChangeWholeDocument(change) => {
            ContentChange {
                range: None,
                text:  change.text,
            }
        }
    }
}
fn position_params(params: &lsp::TextDocumentPositionParams) -> (DocumentId, Position) {
    (
        DocumentId::new(params.text_document.uri.to_string()),
        into_position(params.position),
    )
}
fn into_position(position: lsp::Position) -> Position {
    Position::new(position.line, position.character)
}
fn into_range(range: lsp::Range) -> Range {
    Range::new(into_position(range.start), into_position(range.end))
}
fn into_formatting_options(options: lsp::FormattingOptions) -> FormattingOptions {
    FormattingOptions {
        tab_size:      options.tab_size,
        insert_spaces: options.insert_spaces,
    }
}
fn range_json(range: &Range) -> Value {
    json!({ "start": { "line": range.start.line, "character": range.start.character }, "end": { "line": range.end.line, "character": range.end.character } })
}
fn location_json(location: &Location) -> Value {
    json!({ "uri": location.document.0, "range": range_json(&location.range) })
}
fn text_edit_json(edit: &TextEdit) -> Value {
    json!({ "range": range_json(&edit.range), "newText": edit.new_text })
}
fn severity_number(severity: Severity) -> u8 {
    match severity {
        Severity::Error => 1,
        Severity::Warning => 2,
        Severity::Information => 3,
        Severity::Hint => 4,
    }
}
fn diagnostic_json(diagnostic: &Diagnostic) -> Value {
    json!({ "range": range_json(&diagnostic.range), "severity": severity_number(diagnostic.severity), "code": diagnostic.code, "source": diagnostic.source, "message": diagnostic.message })
}
fn diagnostic_to_lsp(diagnostic: &Diagnostic) -> Result<lsp::Diagnostic, serde_json::Error> {
    serde_json::from_value(diagnostic_json(diagnostic))
}
fn completion_kind_lsp(kind: CompletionKind) -> lsp::CompletionItemKind {
    match kind {
        CompletionKind::Text => lsp::CompletionItemKind::Text,
        CompletionKind::Method => lsp::CompletionItemKind::Method,
        CompletionKind::Function => lsp::CompletionItemKind::Function,
        CompletionKind::Constructor => lsp::CompletionItemKind::Constructor,
        CompletionKind::Field => lsp::CompletionItemKind::Field,
        CompletionKind::Variable => lsp::CompletionItemKind::Variable,
        CompletionKind::Class => lsp::CompletionItemKind::Class,
        CompletionKind::Interface => lsp::CompletionItemKind::Interface,
        CompletionKind::Module => lsp::CompletionItemKind::Module,
        CompletionKind::Property => lsp::CompletionItemKind::Property,
        CompletionKind::Unit => lsp::CompletionItemKind::Unit,
        CompletionKind::Value => lsp::CompletionItemKind::Value,
        CompletionKind::Enum => lsp::CompletionItemKind::Enum,
        CompletionKind::Keyword => lsp::CompletionItemKind::Keyword,
        CompletionKind::Snippet => lsp::CompletionItemKind::Snippet,
        CompletionKind::Constant => lsp::CompletionItemKind::Constant,
        CompletionKind::Struct => lsp::CompletionItemKind::Struct,
        CompletionKind::Event => lsp::CompletionItemKind::Event,
        // LSP has no first-class macro/type completion kind.  Custom values
        // retain the protocol-neutral distinction without pretending a macro
        // is a keyword or a type is a class.
        CompletionKind::Macro => lsp::CompletionItemKind::Custom(1000),
        CompletionKind::Type => lsp::CompletionItemKind::Custom(1001),
    }
}

fn completion_kind_from_lsp(kind: lsp::CompletionItemKind) -> CompletionKind {
    match kind {
        lsp::CompletionItemKind::Text => CompletionKind::Text,
        lsp::CompletionItemKind::Method => CompletionKind::Method,
        lsp::CompletionItemKind::Function => CompletionKind::Function,
        lsp::CompletionItemKind::Constructor => CompletionKind::Constructor,
        lsp::CompletionItemKind::Field => CompletionKind::Field,
        lsp::CompletionItemKind::Variable => CompletionKind::Variable,
        lsp::CompletionItemKind::Class => CompletionKind::Class,
        lsp::CompletionItemKind::Interface => CompletionKind::Interface,
        lsp::CompletionItemKind::Module => CompletionKind::Module,
        lsp::CompletionItemKind::Property => CompletionKind::Property,
        lsp::CompletionItemKind::Unit => CompletionKind::Unit,
        lsp::CompletionItemKind::Value => CompletionKind::Value,
        lsp::CompletionItemKind::Enum => CompletionKind::Enum,
        lsp::CompletionItemKind::Keyword => CompletionKind::Keyword,
        lsp::CompletionItemKind::Snippet => CompletionKind::Snippet,
        lsp::CompletionItemKind::Constant => CompletionKind::Constant,
        lsp::CompletionItemKind::Struct => CompletionKind::Struct,
        lsp::CompletionItemKind::Event => CompletionKind::Event,
        lsp::CompletionItemKind::Color
        | lsp::CompletionItemKind::File
        | lsp::CompletionItemKind::Reference
        | lsp::CompletionItemKind::Folder
        | lsp::CompletionItemKind::EnumMember
        | lsp::CompletionItemKind::Operator
        | lsp::CompletionItemKind::TypeParameter
        | lsp::CompletionItemKind::Custom(_) => CompletionKind::Text,
    }
}

fn lsp_position(position: Position) -> lsp::Position {
    lsp::Position::new(position.line, position.character)
}

fn lsp_range(range: Range) -> lsp::Range {
    lsp::Range::new(lsp_position(range.start), lsp_position(range.end))
}

fn completion_from_lsp(item: lsp::CompletionItem) -> Result<Completion, RequestError> {
    let data = item
        .data
        .as_ref()
        .and_then(Value::as_str)
        .map(OpaqueId::new)
        .ok_or_else(|| RequestError::invalid("completion item is missing opaque data"))?;
    let documentation = item.documentation.map(|documentation| match documentation {
        lsp::Documentation::String(value) => value,
        lsp::Documentation::MarkupContent(value) => value.value,
    });
    let text_edit = item.text_edit.map(|edit| match edit {
        lsp::CompletionItemTextEdit::TextEdit(edit) => TextEdit {
            range:    into_range(edit.range),
            new_text: edit.new_text,
        },
        lsp::CompletionItemTextEdit::InsertReplaceEdit(edit) => TextEdit {
            // The protocol-neutral API intentionally has one replacement
            // range.  The replace range is the conservative representation
            // when a client sends the two-range form back to resolve.
            range:    into_range(edit.replace),
            new_text: edit.new_text,
        },
    });
    Ok(Completion {
        label: item.label,
        kind: item
            .kind
            .map(completion_kind_from_lsp)
            .unwrap_or(CompletionKind::Text),
        detail: item.detail,
        documentation,
        insert_text: item.insert_text,
        sort_text: item.sort_text,
        filter_text: item.filter_text,
        text_edit,
        data: Some(data),
    })
}

fn completion_json(completion: &Completion) -> Result<Value, RequestError> {
    let text_edit = completion.text_edit.as_ref().map(|edit| {
        lsp::CompletionItemTextEdit::TextEdit(lsp::TextEdit::new(
            lsp_range(edit.range),
            edit.new_text.clone(),
        ))
    });
    let item = lsp::CompletionItem::new(
        completion.label.clone(),
        None,
        Some(completion_kind_lsp(completion.kind)),
        None,
        completion.detail.clone(),
        completion
            .documentation
            .clone()
            .map(lsp::Documentation::String),
        None,
        None,
        completion.sort_text.clone(),
        completion.filter_text.clone(),
        completion.insert_text.clone(),
        None,
        None,
        text_edit,
        None,
        None,
        None,
        None,
        completion
            .data
            .as_ref()
            .map(|data| Value::String(data.as_str().to_owned())),
    );
    to_value(item)
}
fn signature_json(signature: &Signature) -> Value {
    json!({ "signatures": [{ "label": signature.label, "documentation": signature.documentation, "parameters": signature.parameters.iter().map(|parameter| json!({ "label": parameter })).collect::<Vec<_>>() }], "activeSignature": 0, "activeParameter": signature.active_parameter })
}
fn hover_json(hover: &Hover) -> Value {
    json!({ "contents": { "kind": "markdown", "value": hover.contents }, "range": hover.range.as_ref().map(range_json) })
}
fn symbol_kind_number(kind: SymbolKind) -> u8 {
    match kind {
        SymbolKind::File => 1,
        SymbolKind::Module => 2,
        SymbolKind::Namespace => 3,
        SymbolKind::Package => 4,
        SymbolKind::Class => 5,
        SymbolKind::Method => 6,
        SymbolKind::Property => 7,
        SymbolKind::Field => 8,
        SymbolKind::Constructor => 9,
        SymbolKind::Enum => 10,
        SymbolKind::Interface => 11,
        SymbolKind::Function => 12,
        SymbolKind::Variable => 13,
        SymbolKind::Constant => 14,
        SymbolKind::String => 15,
        SymbolKind::Number => 16,
        SymbolKind::Boolean => 17,
        SymbolKind::Array => 18,
        SymbolKind::Object => 19,
        SymbolKind::Key => 20,
        SymbolKind::Null => 21,
        SymbolKind::EnumMember => 22,
        SymbolKind::Struct => 23,
        SymbolKind::Event => 24,
        SymbolKind::Macro => 25,
        SymbolKind::TypeAlias => 26,
        SymbolKind::Include => 2,
    }
}

fn symbol_kind_lsp(kind: SymbolKind) -> lsp::SymbolKind {
    match kind {
        SymbolKind::File => lsp::SymbolKind::File,
        SymbolKind::Module => lsp::SymbolKind::Module,
        SymbolKind::Namespace => lsp::SymbolKind::Namespace,
        SymbolKind::Package => lsp::SymbolKind::Package,
        SymbolKind::Class => lsp::SymbolKind::Class,
        SymbolKind::Method => lsp::SymbolKind::Method,
        SymbolKind::Property => lsp::SymbolKind::Property,
        SymbolKind::Field => lsp::SymbolKind::Field,
        SymbolKind::Constructor => lsp::SymbolKind::Constructor,
        SymbolKind::Enum => lsp::SymbolKind::Enum,
        SymbolKind::Interface => lsp::SymbolKind::Interface,
        SymbolKind::Function => lsp::SymbolKind::Function,
        SymbolKind::Variable => lsp::SymbolKind::Variable,
        SymbolKind::Constant => lsp::SymbolKind::Constant,
        SymbolKind::String => lsp::SymbolKind::String,
        SymbolKind::Number => lsp::SymbolKind::Number,
        SymbolKind::Boolean => lsp::SymbolKind::Boolean,
        SymbolKind::Array => lsp::SymbolKind::Array,
        SymbolKind::Object => lsp::SymbolKind::Object,
        SymbolKind::Key => lsp::SymbolKind::Key,
        SymbolKind::Null => lsp::SymbolKind::Null,
        SymbolKind::EnumMember => lsp::SymbolKind::EnumMember,
        SymbolKind::Struct => lsp::SymbolKind::Struct,
        SymbolKind::Event => lsp::SymbolKind::Event,
        SymbolKind::Macro => lsp::SymbolKind::Custom(1000),
        SymbolKind::TypeAlias => lsp::SymbolKind::Custom(1001),
        SymbolKind::Include => lsp::SymbolKind::Custom(1002),
    }
}

fn symbol_kind_from_lsp(kind: lsp::SymbolKind) -> SymbolKind {
    match kind {
        lsp::SymbolKind::File => SymbolKind::File,
        lsp::SymbolKind::Module => SymbolKind::Module,
        lsp::SymbolKind::Namespace => SymbolKind::Namespace,
        lsp::SymbolKind::Package => SymbolKind::Package,
        lsp::SymbolKind::Class => SymbolKind::Class,
        lsp::SymbolKind::Method => SymbolKind::Method,
        lsp::SymbolKind::Property => SymbolKind::Property,
        lsp::SymbolKind::Field => SymbolKind::Field,
        lsp::SymbolKind::Constructor => SymbolKind::Constructor,
        lsp::SymbolKind::Enum => SymbolKind::Enum,
        lsp::SymbolKind::Interface => SymbolKind::Interface,
        lsp::SymbolKind::Function => SymbolKind::Function,
        lsp::SymbolKind::Variable => SymbolKind::Variable,
        lsp::SymbolKind::Constant => SymbolKind::Constant,
        lsp::SymbolKind::String => SymbolKind::String,
        lsp::SymbolKind::Number => SymbolKind::Number,
        lsp::SymbolKind::Boolean => SymbolKind::Boolean,
        lsp::SymbolKind::Array => SymbolKind::Array,
        lsp::SymbolKind::Object => SymbolKind::Object,
        lsp::SymbolKind::Key => SymbolKind::Key,
        lsp::SymbolKind::Null => SymbolKind::Null,
        lsp::SymbolKind::EnumMember => SymbolKind::EnumMember,
        lsp::SymbolKind::Struct => SymbolKind::Struct,
        lsp::SymbolKind::Event => SymbolKind::Event,
        lsp::SymbolKind::Custom(1000) => SymbolKind::Macro,
        lsp::SymbolKind::Custom(1001) => SymbolKind::TypeAlias,
        lsp::SymbolKind::Custom(1002) => SymbolKind::Include,
        lsp::SymbolKind::Operator | lsp::SymbolKind::TypeParameter => SymbolKind::Object,
        lsp::SymbolKind::Custom(_) => SymbolKind::Object,
    }
}

fn symbol_json(symbol: &Symbol) -> Value {
    let mut value = serde_json::Map::from_iter([
        ("name".to_owned(), json!(symbol.name)),
        ("kind".to_owned(), json!(symbol_kind_number(symbol.kind))),
        ("range".to_owned(), range_json(&symbol.location.range)),
        (
            "selectionRange".to_owned(),
            range_json(&symbol.selection_range),
        ),
    ]);
    if let Some(detail) = &symbol.detail {
        value.insert("detail".to_owned(), json!(detail));
    }
    if !symbol.children.is_empty() {
        value.insert(
            "children".to_owned(),
            json!(symbol.children.iter().map(symbol_json).collect::<Vec<_>>()),
        );
    }
    Value::Object(value)
}

fn workspace_symbol_from_lsp(
    symbol: lsp::WorkspaceSymbol,
) -> Result<WorkspaceSymbol, RequestError> {
    let data = symbol
        .data
        .as_ref()
        .and_then(Value::as_str)
        .map(OpaqueId::new)
        .ok_or_else(|| RequestError::invalid("workspace symbol is missing opaque data"))?;
    let (document, range) = match symbol.location {
        lsp::WorkspaceSymbolLocation::Location(location) => (
            DocumentId::new(location.uri.to_string()),
            into_range(location.range),
        ),
        lsp::WorkspaceSymbolLocation::LocationUriOnly(location) => {
            (DocumentId::new(location.uri.to_string()), Range::default())
        }
    };
    let base = symbol.base_symbol_information;
    Ok(WorkspaceSymbol {
        symbol: Symbol {
            name:            base.name,
            kind:            symbol_kind_from_lsp(base.kind),
            location:        Location {
                document,
                range,
            },
            selection_range: range,
            detail:          base.container_name,
            children:        Vec::new(),
        },
        data:   Some(data),
    })
}

fn workspace_symbol_json(symbol: &WorkspaceSymbol) -> Result<Value, RequestError> {
    let uri = symbol
        .symbol
        .location
        .document
        .as_str()
        .parse::<lsp::Uri>()
        .map_err(|error| RequestError::internal(format!("invalid symbol URI: {error}")))?;
    let location = lsp::WorkspaceSymbolLocation::Location(lsp::Location::new(
        uri,
        lsp_range(symbol.symbol.location.range),
    ));
    let base = lsp::BaseSymbolInformation::new(
        symbol.symbol.name.clone(),
        symbol_kind_lsp(symbol.symbol.kind),
        None,
        symbol.symbol.detail.clone(),
    );
    let value = lsp::WorkspaceSymbol::new(
        location,
        symbol
            .data
            .as_ref()
            .map(|data| Value::String(data.as_str().to_owned())),
        base,
    );
    to_value(value)
}

fn rename_preparation_json(prepared: &RenamePreparation) -> Result<Value, RequestError> {
    let result = match &prepared.placeholder {
        Some(placeholder) => lsp::PrepareRenameResult::PrepareRenamePlaceholder(
            lsp::PrepareRenamePlaceholder::new(lsp_range(prepared.range), placeholder.clone()),
        ),
        None => lsp::PrepareRenameResult::Range(lsp_range(prepared.range)),
    };
    to_value(result)
}
fn document_link_json(link: &DocumentLink) -> Value {
    json!({ "range": range_json(&link.range), "target": link.target.as_ref().map(|target| target.0.clone()), "tooltip": link.tooltip })
}
fn code_lens_json(lens: &CodeLens) -> Value {
    let command = lens.command.as_ref().map(|command| {
        lsp::Command::new(
            command.title.clone(),
            None,
            command.command.clone(),
            Some(
                command
                    .arguments
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        )
    });
    // A code lens with no command is a valid unresolved LSP code lens.  Do
    // not manufacture a client command merely to display a reference count.
    serde_json::to_value(lsp::CodeLens::new(lsp_range(lens.range), command, None))
        .unwrap_or_else(|_error| Value::Null)
}
fn call_item_wire(item: &CallHierarchyItem) -> Result<lsp::CallHierarchyItem, RequestError> {
    let uri = item
        .location
        .document
        .as_str()
        .parse::<lsp::Uri>()
        .map_err(|error| RequestError::invalid(format!("invalid call hierarchy URI: {error}")))?;
    Ok(lsp::CallHierarchyItem::new(
        item.name.clone(),
        symbol_kind_lsp(item.kind),
        None,
        item.detail.clone(),
        uri,
        lsp_range(item.location.range),
        lsp_range(item.selection_range),
        item.data
            .as_ref()
            .map(|data| Value::String(data.as_str().to_owned())),
    ))
}
fn call_item_json(item: &CallHierarchyItem) -> Result<Value, RequestError> {
    to_value(call_item_wire(item)?)
}
fn call_item_from_lsp(item: lsp::CallHierarchyItem) -> Result<CallHierarchyItem, RequestError> {
    let data = match item.data {
        None => None,
        Some(Value::String(data)) => Some(OpaqueId::new(data)),
        Some(_) => {
            return Err(RequestError::invalid(
                "call hierarchy item data must be an opaque string",
            ));
        }
    };
    Ok(CallHierarchyItem {
        name: item.name,
        kind: symbol_kind_from_lsp(item.kind),
        location: Location {
            document: DocumentId::new(item.uri.to_string()),
            range:    into_range(item.range),
        },
        selection_range: into_range(item.selection_range),
        detail: item.detail,
        data,
    })
}
fn incoming_call_json(call: &CallHierarchyCall) -> Result<Value, RequestError> {
    to_value(lsp::CallHierarchyIncomingCall::new(
        call_item_wire(&call.from)?,
        call.from_ranges.iter().copied().map(lsp_range).collect(),
    ))
}
fn outgoing_call_json(call: &CallHierarchyCall) -> Result<Value, RequestError> {
    to_value(lsp::CallHierarchyOutgoingCall::new(
        call_item_wire(&call.from)?,
        call.from_ranges.iter().copied().map(lsp_range).collect(),
    ))
}
fn code_action_json(action: &CodeAction) -> Value {
    json!({ "title": action.title, "kind": action.kind, "diagnostics": action.diagnostics.iter().map(diagnostic_json).collect::<Vec<_>>(), "edit": { "changes": action.edits.iter().map(|(document, edits)| (document.0.clone(), Value::Array(edits.iter().map(text_edit_json).collect::<Vec<_>>()))).collect::<serde_json::Map<_, _>>() }, "command": action.command.as_ref().map(|command| json!({ "title": command.title, "command": command.command, "arguments": command.arguments })) })
}
fn inlay_hint_json(hint: &InlayHint) -> Value {
    json!({ "position": { "line": hint.position.line, "character": hint.position.character }, "label": hint.label, "kind": hint.kind.map(|kind| match kind { InlayHintKind::Type => 1, InlayHintKind::Parameter => 2 }), "paddingLeft": hint.padding_left, "paddingRight": hint.padding_right })
}
fn folding_range_json(folding: &FoldingRange) -> Value {
    json!({ "startLine": folding.range.start.line, "startCharacter": folding.range.start.character, "endLine": folding.range.end.line, "endCharacter": folding.range.end.character, "kind": folding.kind, "collapsedText": folding.collapsed_text })
}
fn selection_range_json(selection: &SelectionRange) -> Value {
    json!({ "range": range_json(&selection.range), "parent": selection.parent.as_deref().map(selection_range_json) })
}
fn diagnostic_from_lsp(diagnostic: &lsp::Diagnostic) -> Diagnostic {
    Diagnostic {
        range:    into_range(diagnostic.range),
        severity: match diagnostic.severity {
            Some(lsp::DiagnosticSeverity::Error) | None => Severity::Error,
            Some(lsp::DiagnosticSeverity::Warning) => Severity::Warning,
            Some(lsp::DiagnosticSeverity::Information) => Severity::Information,
            Some(lsp::DiagnosticSeverity::Hint) => Severity::Hint,
            Some(lsp::DiagnosticSeverity::Custom(_)) => Severity::Information,
        },
        code:     diagnostic
            .code
            .as_ref()
            .map(|code| match code {
                lsp::Code::Int(code) => code.to_string(),
                lsp::Code::String(code) => code.clone(),
            })
            .unwrap_or_default(),
        message:  match &diagnostic.message {
            lsp::Message::String(message) => message.clone(),
            lsp::Message::MarkupContent(message) => message.value.clone(),
        },
        source:   diagnostic
            .source
            .clone()
            .unwrap_or_else(|| "client".to_owned()),
    }
}

#[derive(Debug)]
struct RequestError {
    code:    i32,
    message: String,
}
impl RequestError {
    fn parse(error: serde_json::Error) -> Self {
        Self {
            code:    -32602,
            message: error.to_string(),
        }
    }

    fn from(error: IdeError) -> Self {
        Self {
            code:    -32603,
            message: error.to_string(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            code:    -32603,
            message: message.into(),
        }
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self {
            code:    -32602,
            message: message.into(),
        }
    }

    fn method_not_found(method: &str) -> Self {
        Self {
            code:    -32601,
            message: format!("method not found: {method}"),
        }
    }

    fn canceled() -> Self {
        Self {
            code:    -32800,
            message: "request canceled".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        sync::{
            Arc, Condvar, Mutex as StdMutex,
            atomic::{AtomicU64, Ordering},
        },
    };

    use super::*;
    struct TestDatabase {
        generation:     AtomicU64,
        disk_events:    Sender<DiskChangeKind>,
        snapshot_calls: AtomicU64,
    }

    struct TestSnapshot {
        generation: u64,
    }

    impl IdeSnapshot for TestSnapshot {
        fn capabilities(&self) -> IdeCapabilities {
            IdeCapabilities {
                hover: true,
                ..IdeCapabilities::default()
            }
        }

        fn generation(&self) -> u64 {
            self.generation
        }

        fn diagnostics(
            &self,
            _document: &DocumentId,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<Diagnostic>, IdeError> {
            Ok(vec![Diagnostic {
                range:    Range::new(Position::new(0, 0), Position::new(0, 1)),
                severity: Severity::Hint,
                code:     "test".to_owned(),
                message:  "test diagnostic".to_owned(),
                source:   "test".to_owned(),
            }])
        }
    }

    impl IdeDatabase for TestDatabase {
        fn disk_event(
            &self,
            _document: &DocumentId,
            _path: &Path,
            kind: DiskChangeKind,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.disk_events.send(kind).expect("disk event receiver");
            Ok(())
        }

        fn open(
            &self,
            _document: Document,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn change(
            &self,
            _update: DocumentUpdate,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn close(
            &self,
            _document: &DocumentId,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn snapshot(&self) -> Arc<dyn IdeSnapshot> {
            self.snapshot_calls.fetch_add(1, Ordering::AcqRel);
            Arc::new(TestSnapshot {
                generation: self.generation.load(Ordering::Acquire),
            })
        }
    }

    struct SlowMutationDatabase {
        started:    Sender<()>,
        gate:       Arc<(StdMutex<bool>, Condvar)>,
        generation: AtomicU64,
    }

    impl IdeDatabase for SlowMutationDatabase {
        fn open(
            &self,
            _document: Document,
            cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.started.send(()).expect("slow open receiver");
            let (lock, wake) = &*self.gate;
            let mut released = lock.lock().expect("slow open gate");
            while !*released && !cancellation.is_canceled() {
                let (next, _) = wake
                    .wait_timeout(released, std::time::Duration::from_millis(10))
                    .expect("slow open wake");
                released = next;
            }
            if cancellation.is_canceled() {
                return Err(IdeError("canceled".to_owned()));
            }
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn change(
            &self,
            _update: DocumentUpdate,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn close(
            &self,
            _document: &DocumentId,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn snapshot(&self) -> Arc<dyn IdeSnapshot> {
            Arc::new(TestSnapshot {
                generation: self.generation.load(Ordering::Acquire),
            })
        }
    }

    struct RapidMutationDatabase {
        first_started: Sender<()>,
        gate:          Arc<(StdMutex<bool>, Condvar)>,
        generation:    AtomicU64,
        changes:       AtomicU64,
    }

    impl RapidMutationDatabase {
        fn release(&self) {
            let (lock, wake) = &*self.gate;
            if let Ok(mut released) = lock.lock() {
                *released = true;
                wake.notify_all();
            }
        }
    }

    struct GenerationSnapshot {
        generation: u64,
    }

    impl IdeSnapshot for GenerationSnapshot {
        fn capabilities(&self) -> IdeCapabilities {
            IdeCapabilities::default()
        }

        fn generation(&self) -> u64 {
            self.generation
        }

        fn diagnostics(
            &self,
            _document: &DocumentId,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<Diagnostic>, IdeError> {
            Ok(vec![Diagnostic {
                range:    Range::new(Position::new(0, 0), Position::new(0, 1)),
                severity: Severity::Hint,
                code:     "generation".to_owned(),
                message:  format!("generation {}", self.generation),
                source:   "test".to_owned(),
            }])
        }
    }

    impl IdeDatabase for RapidMutationDatabase {
        fn open(
            &self,
            _document: Document,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn change(
            &self,
            _update: DocumentUpdate,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            let change = self.changes.fetch_add(1, Ordering::AcqRel) + 1;
            if change == 1 {
                self.first_started.send(()).expect("first change receiver");
                let (lock, wake) = &*self.gate;
                let mut released = lock.lock().expect("first change gate");
                while !*released {
                    released = wake.wait(released).expect("first change wake");
                }
            }
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn close(
            &self,
            _document: &DocumentId,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn snapshot(&self) -> Arc<dyn IdeSnapshot> {
            Arc::new(GenerationSnapshot {
                generation: self.generation.load(Ordering::Acquire),
            })
        }
    }

    struct FeatureDatabase {
        generation:    Arc<AtomicU64>,
        folder_events: Sender<WorkspaceFolderChange>,
    }

    struct FeatureSnapshot {
        generation: u64,
    }

    fn feature_capabilities() -> IdeCapabilities {
        IdeCapabilities {
            completion:               true,
            completion_resolve:       true,
            signature_help:           true,
            hover:                    true,
            declaration:              true,
            definition:               true,
            implementation:           true,
            type_definition:          true,
            references:               true,
            document_highlight:       true,
            rename:                   true,
            prepare_rename:           true,
            document_symbols:         true,
            workspace_symbols:        true,
            workspace_symbol_resolve: true,
            document_links:           true,
            code_lens:                true,
            code_actions:             true,
            semantic_tokens:          true,
            inlay_hints:              true,
            folding_ranges:           true,
            selection_ranges:         true,
            formatting:               true,
            on_type_formatting:       true,
            call_hierarchy:           true,
            workspace_folders:        true,
        }
    }

    #[test]
    fn formatting_options_cross_protocol_boundary_without_loss() {
        let options = into_formatting_options(lsp::FormattingOptions {
            tab_size: 2,
            insert_spaces: false,
            ..lsp::FormattingOptions::default()
        });
        assert_eq!(
            options,
            FormattingOptions {
                tab_size:      2,
                insert_spaces: false,
            }
        );
    }

    #[test]
    fn generic_inlay_configuration_uses_literal_parameter_default_and_nested_updates() {
        let mut configuration = ServerConfiguration::default();
        assert_eq!(
            configuration.parameter_names,
            ParameterNameHintMode::Literals
        );
        assert!(configuration.enum_values);

        configuration.update(&json!({
            "nwlsp": {
                "inlayHints": {
                    "parameterNames": "all",
                    "enumValues": false
                }
            }
        }));
        assert_eq!(configuration.parameter_names, ParameterNameHintMode::All);
        assert!(!configuration.enum_values);

        configuration.update(&json!({
            "inlayHints": { "parameterNames": "off" }
        }));
        assert_eq!(configuration.parameter_names, ParameterNameHintMode::Off);
        assert!(!configuration.enum_values);
    }

    fn feature_location() -> Location {
        Location {
            document: DocumentId::new("file:///feature.nss"),
            range:    Range::new(Position::new(0, 0), Position::new(0, 3)),
        }
    }

    fn feature_symbol() -> Symbol {
        Symbol {
            name:            "feature".to_owned(),
            kind:            SymbolKind::Function,
            location:        feature_location(),
            selection_range: feature_location().range,
            detail:          Some("void feature()".to_owned()),
            children:        Vec::new(),
        }
    }

    impl IdeSnapshot for FeatureSnapshot {
        fn capabilities(&self) -> IdeCapabilities {
            feature_capabilities()
        }

        fn generation(&self) -> u64 {
            self.generation
        }

        fn completion(
            &self,
            _document: &DocumentId,
            _position: Position,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<Completion>, IdeError> {
            Ok(vec![Completion {
                label:         "feature".to_owned(),
                kind:          CompletionKind::Function,
                detail:        Some("void feature()".to_owned()),
                documentation: None,
                insert_text:   Some("feature()".to_owned()),
                sort_text:     None,
                filter_text:   None,
                text_edit:     None,
                data:          Some(OpaqueId::new("completion-feature")),
            }])
        }

        fn resolve_completion(
            &self,
            completion: &Completion,
            _cancellation: &CancellationToken,
        ) -> Result<Option<Completion>, IdeError> {
            if completion.data.as_ref().map(OpaqueId::as_str) == Some("completion-feature") {
                let mut resolved = completion.clone();
                resolved.documentation = Some("Feature completion".to_owned());
                Ok(Some(resolved))
            } else {
                Ok(None)
            }
        }

        fn hover(
            &self,
            _document: &DocumentId,
            _position: Position,
            _cancellation: &CancellationToken,
        ) -> Result<Option<Hover>, IdeError> {
            Ok(Some(Hover {
                contents: "feature".to_owned(),
                range:    Some(feature_location().range),
            }))
        }

        fn signature_help(
            &self,
            _document: &DocumentId,
            _position: Position,
            _cancellation: &CancellationToken,
        ) -> Result<Option<Signature>, IdeError> {
            Ok(Some(Signature {
                label:            "void feature(int value)".to_owned(),
                documentation:    Some("Feature signature".to_owned()),
                parameters:       vec!["int value".to_owned()],
                active_parameter: Some(0),
            }))
        }

        fn declarations(
            &self,
            _document: &DocumentId,
            _position: Position,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<Location>, IdeError> {
            Ok(vec![feature_location()])
        }

        fn definitions(
            &self,
            _document: &DocumentId,
            _position: Position,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<Location>, IdeError> {
            Ok(vec![feature_location()])
        }

        fn implementations(
            &self,
            _document: &DocumentId,
            _position: Position,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<Location>, IdeError> {
            Ok(vec![feature_location()])
        }

        fn type_definitions(
            &self,
            _document: &DocumentId,
            _position: Position,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<Location>, IdeError> {
            Ok(vec![feature_location()])
        }

        fn references(
            &self,
            _document: &DocumentId,
            _position: Position,
            _include_declaration: bool,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<Location>, IdeError> {
            Ok(vec![feature_location()])
        }

        fn document_highlights(
            &self,
            _document: &DocumentId,
            _position: Position,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<Range>, IdeError> {
            Ok(vec![feature_location().range])
        }

        fn rename(
            &self,
            _document: &DocumentId,
            _position: Position,
            _new_name: &str,
            _cancellation: &CancellationToken,
        ) -> Result<BTreeMap<DocumentId, Vec<TextEdit>>, IdeError> {
            Ok(BTreeMap::from([(
                DocumentId::new("file:///feature.nss"),
                vec![TextEdit {
                    range:    feature_location().range,
                    new_text: "renamed".to_owned(),
                }],
            )]))
        }

        fn prepare_rename(
            &self,
            _document: &DocumentId,
            _position: Position,
            _cancellation: &CancellationToken,
        ) -> Result<Option<RenamePreparation>, IdeError> {
            Ok(Some(RenamePreparation {
                range:       feature_location().range,
                placeholder: Some("feature".to_owned()),
            }))
        }

        fn document_symbols(
            &self,
            _document: &DocumentId,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<Symbol>, IdeError> {
            Ok(vec![feature_symbol()])
        }

        fn workspace_symbols(
            &self,
            _query: &str,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<WorkspaceSymbol>, IdeError> {
            Ok(vec![WorkspaceSymbol {
                symbol: feature_symbol(),
                data:   Some(OpaqueId::new("workspace-feature")),
            }])
        }

        fn resolve_workspace_symbol(
            &self,
            symbol: &WorkspaceSymbol,
            _cancellation: &CancellationToken,
        ) -> Result<Option<WorkspaceSymbol>, IdeError> {
            if symbol.data.as_ref().map(OpaqueId::as_str) == Some("workspace-feature") {
                Ok(Some(symbol.clone()))
            } else {
                Ok(None)
            }
        }

        fn document_links(
            &self,
            _document: &DocumentId,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<DocumentLink>, IdeError> {
            Ok(vec![DocumentLink {
                range:   feature_location().range,
                target:  Some(DocumentId::new("file:///included.nss")),
                tooltip: Some("Included source".to_owned()),
            }])
        }

        fn code_lens(
            &self,
            _document: &DocumentId,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<CodeLens>, IdeError> {
            Ok(vec![CodeLens {
                range:   feature_location().range,
                title:   "1 reference".to_owned(),
                // A reference count is display-only in this transport test;
                // do not invent a client command that the server does not
                // actually register.
                command: None,
            }])
        }

        fn execute_command(
            &self,
            command: &str,
            arguments: &[String],
            _cancellation: &CancellationToken,
        ) -> Result<Option<CommandResult>, IdeError> {
            if command == "nwlsp.showReferences" && arguments == ["feature-lens", "1", "1"] {
                return Ok(Some(CommandResult::Locations(vec![feature_location()])));
            }
            Ok(None)
        }

        fn call_hierarchy_prepare(
            &self,
            _document: &DocumentId,
            _position: Position,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<CallHierarchyItem>, IdeError> {
            Ok(vec![CallHierarchyItem {
                name:            "feature".to_owned(),
                kind:            SymbolKind::Function,
                location:        feature_location(),
                selection_range: Range::new(Position::new(0, 1), Position::new(0, 3)),
                detail:          Some("void feature()".to_owned()),
                data:            Some(OpaqueId::new("call-feature")),
            }])
        }

        fn call_hierarchy_incoming(
            &self,
            item: &CallHierarchyItem,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<CallHierarchyCall>, IdeError> {
            Ok(vec![CallHierarchyCall {
                from:        item.clone(),
                from_ranges: vec![feature_location().range],
            }])
        }

        fn call_hierarchy_outgoing(
            &self,
            item: &CallHierarchyItem,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<CallHierarchyCall>, IdeError> {
            Ok(vec![CallHierarchyCall {
                from:        item.clone(),
                from_ranges: vec![feature_location().range],
            }])
        }

        fn code_actions(
            &self,
            _document: &DocumentId,
            _diagnostics: &[Diagnostic],
            _cancellation: &CancellationToken,
        ) -> Result<Vec<CodeAction>, IdeError> {
            Ok(vec![CodeAction {
                title:       "Rename feature".to_owned(),
                kind:        Some("quickfix".to_owned()),
                diagnostics: Vec::new(),
                edits:       BTreeMap::from([(
                    DocumentId::new("file:///feature.nss"),
                    vec![TextEdit {
                        range:    feature_location().range,
                        new_text: "renamed".to_owned(),
                    }],
                )]),
                command:     None,
            }])
        }

        fn inlay_hints(
            &self,
            _document: &DocumentId,
            _range: Option<Range>,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<InlayHint>, IdeError> {
            Ok(vec![InlayHint {
                position:             Position::new(0, 3),
                label:                " : int".to_owned(),
                kind:                 Some(InlayHintKind::Type),
                parameter_is_literal: false,
                padding_left:         true,
                padding_right:        false,
            }])
        }

        fn folding_ranges(
            &self,
            _document: &DocumentId,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<FoldingRange>, IdeError> {
            Ok(vec![FoldingRange {
                range:          feature_location().range,
                kind:           Some("region".to_owned()),
                collapsed_text: Some("feature".to_owned()),
            }])
        }

        fn selection_ranges(
            &self,
            _document: &DocumentId,
            _positions: &[Position],
            _cancellation: &CancellationToken,
        ) -> Result<Vec<SelectionRange>, IdeError> {
            Ok(vec![SelectionRange {
                range:  feature_location().range,
                parent: Some(Box::new(SelectionRange {
                    range:  Range::new(Position::new(0, 0), Position::new(0, 8)),
                    parent: None,
                })),
            }])
        }

        fn formatting(
            &self,
            _document: &DocumentId,
            _range: Option<Range>,
            _options: FormattingOptions,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<TextEdit>, IdeError> {
            Ok(vec![TextEdit {
                range:    feature_location().range,
                new_text: "feature".to_owned(),
            }])
        }

        fn on_type_formatting(
            &self,
            _document: &DocumentId,
            _position: Position,
            _trigger_character: &str,
            _options: FormattingOptions,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<TextEdit>, IdeError> {
            Ok(vec![TextEdit {
                range:    feature_location().range,
                new_text: "feature".to_owned(),
            }])
        }

        fn semantic_tokens(
            &self,
            _document: &DocumentId,
            _range: Option<Range>,
            _cancellation: &CancellationToken,
        ) -> Result<Vec<SemanticToken>, IdeError> {
            Ok(vec![SemanticToken {
                range:      feature_location().range,
                token_type: "function".to_owned(),
                modifiers:  Vec::new(),
            }])
        }
    }

    impl IdeDatabase for FeatureDatabase {
        fn workspace_folders_changed(
            &self,
            change: WorkspaceFolderChange,
            cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            if cancellation.is_canceled() {
                return Err(IdeError("canceled".to_owned()));
            }
            self.folder_events
                .send(change)
                .map_err(|error| IdeError(error.to_string()))
        }

        fn open(
            &self,
            _document: Document,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn change(
            &self,
            _update: DocumentUpdate,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn close(
            &self,
            _document: &DocumentId,
            _cancellation: &CancellationToken,
        ) -> Result<(), IdeError> {
            self.generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        fn snapshot(&self) -> Arc<dyn IdeSnapshot> {
            Arc::new(FeatureSnapshot {
                generation: self.generation.load(Ordering::Acquire),
            })
        }
    }

    fn feature_database() -> (
        Arc<FeatureDatabase>,
        crossbeam_channel::Receiver<WorkspaceFolderChange>,
    ) {
        let (folder_events, receiver) = crossbeam_channel::unbounded();
        let database = Arc::new(FeatureDatabase {
            generation: Arc::new(AtomicU64::new(0)),
            folder_events,
        });
        (database, receiver)
    }

    #[test]
    fn capability_table_is_derived_from_adapter() {
        let capabilities = IdeCapabilities {
            definition: true,
            ..IdeCapabilities::default()
        };
        let value = capabilities_json(capabilities);
        assert!(value.get("definitionProvider").is_some());
        assert!(value.get("hoverProvider").is_none());
        assert!(value.get("typeHierarchyProvider").is_none());
        assert!(value.get("executeCommandProvider").is_none());

        let value = capabilities_json(IdeCapabilities {
            code_lens: true,
            ..IdeCapabilities::default()
        });
        assert!(value.get("codeLensProvider").is_some());
        // `nwlsp.showReferences` is a client UI command. Advertising it as a
        // server command makes vscode-languageclient register a competing
        // handler and prevents the client from opening the references view.
        assert!(value.get("executeCommandProvider").is_none());
    }

    #[test]
    fn unsupported_resolve_and_prepare_endpoints_are_not_advertised() {
        let value = capabilities_json(IdeCapabilities {
            completion: true,
            workspace_symbols: true,
            rename: true,
            ..IdeCapabilities::default()
        });
        assert_eq!(value["completionProvider"]["resolveProvider"], json!(false));
        assert_eq!(value["renameProvider"]["prepareProvider"], json!(false));
        assert!(value.get("workspaceSymbolResolveProvider").is_none());
        assert!(value.get("workDoneProgress").is_none());
    }

    #[test]
    fn resolved_endpoints_round_trip_generated_types_and_opaque_ids() {
        let (database, _folder_events) = feature_database();
        let state = ServerState::new(database);
        let position_params = json!({
            "textDocument": { "uri": "file:///feature.nss" },
            "position": { "line": 0, "character": 0 }
        });

        let completion_request = Request {
            id:     RequestId::from("completion".to_owned()),
            method: lsp::LspRequestMethod::TextDocumentCompletion.to_string(),
            params: position_params.clone(),
        };
        let completion_response =
            dispatch_request(&state, &completion_request, &CancellationToken::default());
        let completion_items: Vec<lsp::CompletionItem> = serde_json::from_value(
            completion_response
                .response_result
                .expect("completion result"),
        )
        .expect("typed completion result");
        assert_eq!(completion_items[0].data, Some(json!("completion-feature")));

        let resolved_completion = dispatch_request(
            &state,
            &Request {
                id:     RequestId::from("completion-resolve".to_owned()),
                method: lsp::LspRequestMethod::CompletionItemResolve.to_string(),
                params: serde_json::to_value(&completion_items[0]).expect("completion params"),
            },
            &CancellationToken::default(),
        );
        let resolved_completion: lsp::CompletionItem = serde_json::from_value(
            resolved_completion
                .response_result
                .expect("resolved completion result"),
        )
        .expect("typed resolved completion");
        assert!(resolved_completion.documentation.is_some());
        assert_eq!(resolved_completion.data, Some(json!("completion-feature")));

        let workspace_response = dispatch_request(
            &state,
            &Request {
                id:     RequestId::from("workspace-symbol".to_owned()),
                method: lsp::LspRequestMethod::WorkspaceSymbol.to_string(),
                params: json!({ "query": "feature" }),
            },
            &CancellationToken::default(),
        );
        let workspace_symbols: Vec<lsp::WorkspaceSymbol> = serde_json::from_value(
            workspace_response
                .response_result
                .expect("workspace symbol result"),
        )
        .expect("typed workspace symbols");
        assert_eq!(workspace_symbols.len(), 1);
        assert_eq!(workspace_symbols[0].data, Some(json!("workspace-feature")));
        let resolved_workspace = dispatch_request(
            &state,
            &Request {
                id:     RequestId::from("workspace-symbol-resolve".to_owned()),
                method: lsp::LspRequestMethod::WorkspaceSymbolResolve.to_string(),
                params: serde_json::to_value(&workspace_symbols[0]).expect("symbol params"),
            },
            &CancellationToken::default(),
        );
        assert!(resolved_workspace.response_result.is_ok());
        assert_eq!(
            serde_json::from_value::<lsp::WorkspaceSymbol>(
                resolved_workspace
                    .response_result
                    .expect("resolved symbol result")
            )
            .expect("typed resolved symbol")
            .data,
            Some(json!("workspace-feature"))
        );

        let prepared = dispatch_request(
            &state,
            &Request {
                id:     RequestId::from("prepare-rename".to_owned()),
                method: lsp::LspRequestMethod::TextDocumentPrepareRename.to_string(),
                params: position_params,
            },
            &CancellationToken::default(),
        );
        let prepared: lsp::PrepareRenameResult =
            serde_json::from_value(prepared.response_result.expect("prepare rename result"))
                .expect("typed prepare rename result");
        assert!(matches!(
            prepared,
            lsp::PrepareRenameResult::PrepareRenamePlaceholder(_)
        ));

        let executed = dispatch_request(
            &state,
            &Request {
                id:     RequestId::from("execute-references".to_owned()),
                method: lsp::LspRequestMethod::WorkspaceExecuteCommand.to_string(),
                params: json!({
                    "command": "nwlsp.showReferences",
                    "arguments": ["feature-lens", "1", "1"]
                }),
            },
            &CancellationToken::default(),
        );
        assert!(
            executed.response_result.is_ok(),
            "command failed: {:?}",
            executed.response_result
        );
        let locations: Vec<lsp::Location> =
            serde_json::from_value(executed.response_result.expect("execute result"))
                .expect("typed execute result");
        assert_eq!(locations.len(), 1);
        assert_eq!(locations[0].uri.to_string(), "file:///feature.nss");
    }

    #[test]
    fn initialize_capabilities_round_trip_through_generated_types() {
        let capabilities = IdeCapabilities {
            completion:               true,
            completion_resolve:       true,
            signature_help:           true,
            hover:                    true,
            declaration:              true,
            definition:               true,
            implementation:           true,
            type_definition:          true,
            references:               true,
            document_highlight:       true,
            rename:                   true,
            prepare_rename:           true,
            document_symbols:         true,
            workspace_symbols:        true,
            workspace_symbol_resolve: true,
            document_links:           true,
            code_lens:                true,
            code_actions:             true,
            semantic_tokens:          true,
            inlay_hints:              true,
            folding_ranges:           true,
            selection_ranges:         true,
            formatting:               true,
            on_type_formatting:       true,
            call_hierarchy:           true,
            workspace_folders:        true,
        };
        let result = initialize_result(capabilities).expect("typed initialize result");
        let result: lsp::InitializeResult = serde_json::from_value(result).expect("initialize");
        let capabilities = serde_json::to_value(result.capabilities).expect("capabilities");
        assert_eq!(
            capabilities["completionProvider"]["resolveProvider"],
            json!(true)
        );
        assert_eq!(
            capabilities["renameProvider"]["prepareProvider"],
            json!(true)
        );
        assert_eq!(
            capabilities["workspaceSymbolProvider"]["resolveProvider"],
            json!(true)
        );
        assert_eq!(
            capabilities["workspace"]["workspaceFolders"]["supported"],
            json!(true)
        );
    }

    #[test]
    fn initialization_prefers_typed_workspace_folders_over_legacy_root() {
        let params: lsp::InitializeParams = serde_json::from_value(json!({
            "processId": null,
            "rootUri": "file:///legacy-root",
            "workspaceFolders": [
                { "uri": "file:///workspace-a", "name": "workspace-a" },
                { "uri": "file:///workspace-b", "name": "workspace-b" }
            ],
            "capabilities": {
                "general": { "positionEncodings": ["utf-16"] }
            }
        }))
        .expect("typed initialize params");
        let initialization = initialization_from_lsp(&params).expect("initialization");
        assert_eq!(
            initialization.workspace_roots,
            vec![
                DocumentId::new("file:///workspace-a"),
                DocumentId::new("file:///workspace-b")
            ]
        );
    }

    #[test]
    fn production_adapter_discovers_existing_workspace_sources_on_initialize() {
        let directory = tempfile::tempdir().expect("workspace directory");
        let nested = directory.path().join("scripts");
        std::fs::create_dir_all(&nested).expect("nested source directory");
        let source = nested.join("main.nss");
        std::fs::write(&source, b"void main() {}\n").expect("workspace source");
        let ignored = directory.path().join("target");
        std::fs::create_dir_all(&ignored).expect("ignored directory");
        let ignored_source = ignored.join("generated.nss");
        std::fs::write(&ignored_source, b"void generated() {}\n").expect("ignored source");

        let host = Arc::new(AnalysisHost::new());
        let adapter = AnalysisHostAdapter {
            host:            Arc::clone(&host),
            workspace_roots: Arc::new(Mutex::new(Vec::new())),
        };
        adapter
            .initialize(&Initialization {
                workspace_roots:       vec![DocumentId::new(
                    Url::from_directory_path(directory.path())
                        .expect("workspace URI")
                        .to_string(),
                )],
                position_encoding:     PositionEncoding::Utf16,
                dynamic_file_watching: false,
                work_done_progress:    false,
            })
            .expect("workspace initialization");

        let analysis = host.analysis();
        let source_id = analysis
            .vfs()
            .file_for_path(&source)
            .expect("workspace file loaded")
            .id();
        assert!(analysis.root_contexts().any(|context| {
            analysis
                .projects()
                .project(context.project_id())
                .is_some_and(|project| {
                    project
                        .compilation_roots()
                        .iter()
                        .any(|root| root.root_file() == source_id)
                })
        }));
        assert!(analysis.vfs().file_for_path(&ignored_source).is_none());
    }

    #[test]
    fn workspace_scan_is_deterministic_and_filters_generated_directories() {
        let directory = tempfile::tempdir().expect("workspace directory");
        let root = directory.path();
        std::fs::write(root.join(nwpkg::PROJECT_MANIFEST_FILENAME), b"[project]\n")
            .expect("manifest");
        std::fs::write(root.join(nwpkg::PACKAGE_LOCK_FILENAME), b"version = 1\n")
            .expect("lockfile");
        std::fs::create_dir_all(root.join("src")).expect("source directory");
        std::fs::write(root.join("src/main.nss"), b"void main() {}\n").expect("source");
        for ignored in ["build", "vendor", "target"] {
            std::fs::create_dir_all(root.join(ignored)).expect("ignored directory");
            std::fs::write(
                root.join(ignored).join("generated.nss"),
                b"void generated() {}\n",
            )
            .expect("ignored source");
        }

        let paths = workspace_source_paths(&[root.to_owned()], None).expect("workspace scan");
        let expected = vec![
            root.join(nwpkg::PACKAGE_LOCK_FILENAME),
            root.join(nwpkg::PROJECT_MANIFEST_FILENAME),
            root.join("src/main.nss"),
        ];
        assert_eq!(paths, expected);
        assert!(is_watched_source(Path::new("nwpkg.toml")));
        assert!(is_watched_source(Path::new("nwpkg.lock")));
        assert!(!is_watched_source(Path::new("nwpkg.toml.bak")));
        assert!(!is_watched_source(Path::new("other.toml")));

        // An explicitly opened root remains discoverable even when its name
        // matches a generated-directory filter.
        let explicit = root.join("build");
        let explicit_paths = workspace_source_paths(&[explicit.clone()], None)
            .expect("explicit generated root scan");
        assert_eq!(
            explicit_paths,
            vec![explicit.join("generated.nss")],
            "an explicit root must not inherit the directory exclusion"
        );

        let cancellation = CancellationToken::default();
        cancellation.cancel();
        assert!(workspace_source_paths(&[root.to_owned()], Some(&cancellation)).is_err());
    }

    #[test]
    fn open_diagnostics_use_one_snapshot_and_close_clears_tokens() {
        let (disk_events, _disk_receiver) = crossbeam_channel::unbounded();
        let database = Arc::new(TestDatabase {
            generation: AtomicU64::new(0),
            disk_events,
            snapshot_calls: AtomicU64::new(0),
        });
        let state = ServerState::new(Arc::clone(&database) as Arc<dyn IdeDatabase>);
        let first = DocumentId::new("file:///first.nss");
        let second = DocumentId::new("file:///second.nss");
        state.open_document(first.clone());
        state.open_document(second.clone());
        state.token_cache.lock().expect("token cache").insert(
            first.clone(),
            TokenCache {
                result_id: "result".to_owned(),
                data:      vec![1, 2, 3, 4, 5],
            },
        );

        let (output, receiver) = crossbeam_channel::unbounded();
        publish_open_diagnostics(&state, &output, &CancellationToken::default())
            .expect("publish diagnostics");
        assert_eq!(database.snapshot_calls.load(Ordering::Acquire), 1);
        let mut published = Vec::new();
        for _ in 0..2 {
            let Message::Notification(notification) = receiver.recv().expect("diagnostics") else {
                panic!("expected diagnostics notification");
            };
            let params: lsp::PublishDiagnosticsParams =
                serde_json::from_value(notification.params).expect("typed diagnostics");
            published.push(params.uri.to_string());
        }
        assert_eq!(
            published,
            vec![first.as_str().to_owned(), second.as_str().to_owned()]
        );

        run_notification_work_at(
            &state,
            &output,
            NotificationWork::Close(first.clone()),
            &CancellationToken::default(),
            None,
        )
        .expect("close document");
        let Message::Notification(notification) = receiver.recv().expect("clear diagnostics")
        else {
            panic!("expected clear diagnostics notification");
        };
        let params: lsp::PublishDiagnosticsParams =
            serde_json::from_value(notification.params).expect("typed clear diagnostics");
        assert_eq!(params.uri.to_string(), first.as_str());
        assert!(params.diagnostics.is_empty());
        assert!(!state.open_documents().contains(&first));
        assert!(
            !state
                .token_cache
                .lock()
                .expect("token cache")
                .contains_key(&first)
        );
    }

    #[test]
    fn fallback_watcher_updates_when_workspace_folders_change() {
        let first_directory = tempfile::tempdir().expect("first workspace");
        let second_directory = tempfile::tempdir().expect("second workspace");
        let first_uri = Url::from_directory_path(first_directory.path()).expect("first URI");
        let second_uri = Url::from_directory_path(second_directory.path()).expect("second URI");
        let (disk_events, disk_receiver) = crossbeam_channel::unbounded();
        let state = ServerState::new(Arc::new(TestDatabase {
            generation: AtomicU64::new(0),
            disk_events,
            snapshot_calls: AtomicU64::new(0),
        }));
        state.set_initialization(Initialization {
            workspace_roots:       vec![DocumentId::new(first_uri.to_string())],
            position_encoding:     PositionEncoding::Utf16,
            dynamic_file_watching: false,
            work_done_progress:    false,
        });
        let (output, _output_receiver) = crossbeam_channel::unbounded();
        let executor = WorkExecutor::new(&state, &output).expect("worker pool");
        let watcher = FallbackWatcher::new(&state, &executor)
            .expect("watcher setup")
            .expect("fallback watcher");
        state.install_fallback_watcher(Some(watcher));

        state
            .apply_workspace_folder_change(&WorkspaceFolderChange {
                added:   vec![WorkspaceFolder {
                    uri:  DocumentId::new(second_uri.to_string()),
                    name: "second".to_owned(),
                }],
                removed: vec![DocumentId::new(first_uri.to_string())],
            })
            .expect("workspace watcher update");
        assert_eq!(
            state
                .initialization()
                .expect("initialization")
                .workspace_roots,
            vec![DocumentId::new(second_uri.to_string())]
        );

        let manifest = second_directory
            .path()
            .join(nwpkg::PROJECT_MANIFEST_FILENAME);
        std::fs::write(&manifest, b"[project]\n").expect("new workspace manifest");
        let kind = disk_receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("new workspace watcher event");
        assert!(matches!(
            kind,
            DiskChangeKind::Created | DiskChangeKind::Changed
        ));

        state.clear_fallback_watcher();
        drop(executor);
    }

    #[test]
    fn semantic_tokens_support_full_range_and_delta_queries() {
        let (database, _folder_events) = feature_database();
        let state = ServerState::new(database);
        let full_request = Request {
            id:     RequestId::from("semantic-full".to_owned()),
            method: lsp::LspRequestMethod::TextDocumentSemanticTokensFull.to_string(),
            params: json!({ "textDocument": { "uri": "file:///feature.nss" } }),
        };
        let full = dispatch_request(&state, &full_request, &CancellationToken::default());
        let full_value = full.response_result.expect("full semantic tokens");
        let full_result: lsp::SemanticTokens =
            serde_json::from_value(full_value.clone()).expect("typed full semantic tokens");
        let result_id = full_result.result_id.clone().expect("full result id");
        // `gen-lsp-types` decodes the flat five-u32 wire sequence into one
        // `SemanticToken` per five values.
        assert_eq!(full_result.data.len(), 1);
        assert_eq!(<[u32; 5]>::from(full_result.data[0]), [0, 0, 3, 12, 0]);

        let range = dispatch_request(
            &state,
            &Request {
                id:     RequestId::from("semantic-range".to_owned()),
                method: lsp::LspRequestMethod::TextDocumentSemanticTokensRange.to_string(),
                params: json!({
                    "textDocument": { "uri": "file:///feature.nss" },
                    "range": {
                        "start": { "line": 0, "character": 0 },
                        "end": { "line": 0, "character": 3 }
                    }
                }),
            },
            &CancellationToken::default(),
        );
        let range_result: lsp::SemanticTokens =
            serde_json::from_value(range.response_result.expect("range semantic tokens"))
                .expect("typed range semantic tokens");
        assert!(range_result.result_id.is_some());

        let delta = dispatch_request(
            &state,
            &Request {
                id:     RequestId::from("semantic-delta".to_owned()),
                method: lsp::LspRequestMethod::TextDocumentSemanticTokensFullDelta.to_string(),
                params: json!({
                    "textDocument": { "uri": "file:///feature.nss" },
                    "previousResultId": result_id
                }),
            },
            &CancellationToken::default(),
        );
        let delta: lsp::SemanticTokensDelta =
            serde_json::from_value(delta.response_result.expect("delta semantic tokens"))
                .expect("typed delta semantic tokens");
        assert!(delta.result_id.is_some());
        assert_eq!(delta.edits.len(), 1);
    }

    #[test]
    fn cancellation_and_generation_changes_suppress_request_results() {
        let (database, _folder_events) = feature_database();
        let state = ServerState::new(Arc::clone(&database) as Arc<dyn IdeDatabase>);
        let request = Request {
            id:     RequestId::from("canceled".to_owned()),
            method: lsp::LspRequestMethod::TextDocumentHover.to_string(),
            params: json!({
                "textDocument": { "uri": "file:///feature.nss" },
                "position": { "line": 0, "character": 0 }
            }),
        };
        let cancellation = CancellationToken::default();
        cancellation.cancel();
        let canceled = dispatch_request(&state, &request, &cancellation);
        assert_eq!(
            canceled.response_result.expect_err("canceled request").code,
            -32800
        );

        let (output, receiver) = crossbeam_channel::unbounded();
        database.generation.store(1, Ordering::Release);
        run_request_work_with_generation(
            &state,
            &output,
            Request {
                id:     RequestId::from("stale".to_owned()),
                method: lsp::LspRequestMethod::TextDocumentHover.to_string(),
                params: json!({
                    "textDocument": { "uri": "file:///feature.nss" },
                    "position": { "line": 0, "character": 0 }
                }),
            },
            CancellationToken::default(),
            0,
            0,
        );
        let stale = receiver.recv().expect("stale response");
        assert!(matches!(
            stale,
            Message::Response(response)
                if response.response_result.as_ref().is_err_and(|error| error.code == -32801)
        ));
    }

    #[test]
    fn shutdown_cancellation_releases_request_and_progress_state() {
        let (database, _folder_events) = feature_database();
        let state = ServerState::new(database);
        let request_token = CancellationToken::default();
        let progress_token = CancellationToken::default();
        let mutation_token = CancellationToken::default();
        state.requests.lock().expect("request map").insert(
            RequestId::from("queued".to_owned()),
            RequestEntry {
                token:  request_token.clone(),
                key:    None,
                ticket: 1,
            },
        );
        state
            .progress
            .lock()
            .expect("progress map")
            .insert("progress".to_owned(), progress_token.clone());
        state
            .mutations
            .lock()
            .expect("mutation map")
            .insert(1, mutation_token.clone());

        state.cancel_requests();

        assert!(request_token.is_canceled());
        assert!(progress_token.is_canceled());
        assert!(mutation_token.is_canceled());
        assert!(state.requests.lock().expect("request map").is_empty());
        assert!(state.progress.lock().expect("progress map").is_empty());
        assert!(state.mutations.lock().expect("mutation map").is_empty());
    }

    #[test]
    fn request_queue_prunes_canceled_and_superseded_reads_before_capacity_fails() {
        let queue = RequestQueue::new(2);
        let old_token = CancellationToken::default();
        let old_key = RequestSupersessionKey {
            method:   lsp::LspRequestMethod::TextDocumentHover.to_string(),
            document: DocumentId::new("file:///same.nss"),
        };
        let unrelated_token = CancellationToken::default();
        queue
            .try_push(
                Work::Request {
                    request: Request {
                        id:     RequestId::from("old".to_owned()),
                        method: old_key.method.clone(),
                        params: json!({}),
                    },
                    token:   old_token.clone(),
                    ticket:  1,
                    barrier: 0,
                    key:     Some(old_key.clone()),
                },
                || {},
            )
            .expect("queue old request");
        queue
            .try_push(
                Work::Request {
                    request: Request {
                        id:     RequestId::from("unrelated".to_owned()),
                        method: lsp::LspRequestMethod::WorkspaceSymbol.to_string(),
                        params: json!({ "query": "x" }),
                    },
                    token:   unrelated_token.clone(),
                    ticket:  2,
                    barrier: 0,
                    key:     None,
                },
                || {},
            )
            .expect("queue unrelated request");

        let removed = queue
            .try_push(
                Work::Request {
                    request: Request {
                        id:     RequestId::from("new".to_owned()),
                        method: old_key.method.clone(),
                        params: json!({}),
                    },
                    token:   CancellationToken::default(),
                    ticket:  3,
                    barrier: 0,
                    key:     Some(old_key),
                },
                || {},
            )
            .expect("new request replaces queued read");
        assert_eq!(removed.len(), 1);
        assert!(matches!(
            &removed[0],
            Work::Request { request, .. } if request.id == RequestId::from("old".to_owned())
        ));
        assert!(
            !old_token.is_canceled(),
            "executor owns cancellation response"
        );
        assert!(!unrelated_token.is_canceled());

        let stopping = std::sync::atomic::AtomicBool::new(false);
        let first = queue.pop(&stopping).expect("unrelated remains queued");
        assert!(matches!(
            first,
            Work::Request { request, .. } if request.id == RequestId::from("unrelated".to_owned())
        ));
        let second = queue.pop(&stopping).expect("new request remains queued");
        assert!(matches!(
            second,
            Work::Request { request, .. } if request.id == RequestId::from("new".to_owned())
        ));
    }

    #[test]
    fn supersession_is_limited_to_ephemeral_document_reads() {
        let params = json!({
            "textDocument": { "uri": "file:///same.nss" },
            "position": { "line": 0, "character": 0 }
        });
        let request = |method: lsp::LspRequestMethod<'static>| Request {
            id:     RequestId::from(method.to_string()),
            method: method.to_string(),
            params: params.clone(),
        };
        for method in [
            lsp::LspRequestMethod::TextDocumentCompletion,
            lsp::LspRequestMethod::TextDocumentHover,
            lsp::LspRequestMethod::TextDocumentDefinition,
            lsp::LspRequestMethod::TextDocumentReferences,
            lsp::LspRequestMethod::TextDocumentSemanticTokensFull,
            lsp::LspRequestMethod::TextDocumentInlayHint,
        ] {
            assert!(
                request_supersession_key(&request(method)).is_some(),
                "ephemeral read should be supersedable: {method}"
            );
        }
        for method in [
            lsp::LspRequestMethod::TextDocumentRename,
            lsp::LspRequestMethod::TextDocumentPrepareRename,
            lsp::LspRequestMethod::TextDocumentCodeAction,
            lsp::LspRequestMethod::TextDocumentCodeLens,
            lsp::LspRequestMethod::TextDocumentDocumentSymbol,
            lsp::LspRequestMethod::TextDocumentDocumentLink,
            lsp::LspRequestMethod::TextDocumentFormatting,
            lsp::LspRequestMethod::TextDocumentRangeFormatting,
            lsp::LspRequestMethod::TextDocumentOnTypeFormatting,
        ] {
            assert!(
                request_supersession_key(&request(method)).is_none(),
                "user action/view should retain its request: {method}"
            );
        }
    }

    #[test]
    fn newer_document_query_cancels_only_the_older_same_method_and_document() {
        let (database, _folder_events) = feature_database();
        let state = ServerState::new(database);
        let document = DocumentId::new("file:///same.nss");
        let hover_key = RequestSupersessionKey {
            method:   lsp::LspRequestMethod::TextDocumentHover.to_string(),
            document: document.clone(),
        };
        let completion_key = RequestSupersessionKey {
            method: lsp::LspRequestMethod::TextDocumentCompletion.to_string(),
            document,
        };
        let old_hover = CancellationToken::default();
        let old_hover_ticket = state.prepare_request(
            RequestId::from("old-hover".to_owned()),
            old_hover.clone(),
            Some(hover_key.clone()),
        );
        state.activate_request(&RequestId::from("old-hover".to_owned()), old_hover_ticket);
        let other_method = CancellationToken::default();
        let other_method_ticket = state.prepare_request(
            RequestId::from("completion".to_owned()),
            other_method.clone(),
            Some(completion_key),
        );
        state.activate_request(
            &RequestId::from("completion".to_owned()),
            other_method_ticket,
        );
        let new_hover = CancellationToken::default();
        let new_hover_ticket = state.prepare_request(
            RequestId::from("new-hover".to_owned()),
            new_hover.clone(),
            Some(hover_key),
        );
        state.activate_request(&RequestId::from("new-hover".to_owned()), new_hover_ticket);

        assert!(old_hover.is_canceled());
        assert!(!other_method.is_canceled());
        assert!(!new_hover.is_canceled());
    }

    #[test]
    fn slow_mutation_does_not_block_reader_cancellation_or_shutdown() {
        let (started, started_receiver) = crossbeam_channel::bounded(1);
        let database = Arc::new(SlowMutationDatabase {
            started,
            gate: Arc::new((StdMutex::new(false), Condvar::new())),
            generation: AtomicU64::new(0),
        });
        let (server_connection, client_connection) = Connection::memory();
        let server = thread::spawn({
            let database = Arc::clone(&database);
            move || run_connection(server_connection, ServerState::new(database))
        });

        client_connection
            .sender
            .send(Message::Request(Request {
                id:     RequestId::from("initialize".to_owned()),
                method: lsp::LspRequestMethod::Initialize.to_string(),
                params: json!({
                    "processId": null,
                    "rootUri": null,
                    "workspaceFolders": [],
                    "capabilities": { "general": { "positionEncodings": ["utf-16"] } }
                }),
            }))
            .expect("initialize");
        let _ = client_connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("initialize response");
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::Initialized.to_string(),
                params: Value::Null,
            }))
            .expect("initialized");
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::TextDocumentDidOpen.to_string(),
                params: json!({
                    "textDocument": {
                        "uri": "file:///slow.nss",
                        "languageId": "nwscript",
                        "version": 1,
                        "text": "void main() {}"
                    }
                }),
            }))
            .expect("slow open");
        started_receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("slow mutation started");

        let request_id = RequestId::from("cancel-me".to_owned());
        client_connection
            .sender
            .send(Message::Request(Request {
                id:     request_id.clone(),
                method: lsp::LspRequestMethod::TextDocumentHover.to_string(),
                params: json!({
                    "textDocument": { "uri": "file:///slow.nss" },
                    "position": { "line": 0, "character": 1 }
                }),
            }))
            .expect("hover request");
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::CancelRequest.to_string(),
                params: json!({ "id": request_id }),
            }))
            .expect("cancel request");
        let canceled = client_connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("cancellation response while mutation is blocked");
        assert!(matches!(
            canceled,
            Message::Response(response)
                if response.response_result.as_ref().is_err_and(|error| error.code == -32800)
        ));

        client_connection
            .sender
            .send(Message::Request(Request {
                id:     RequestId::from("shutdown".to_owned()),
                method: lsp::LspRequestMethod::Shutdown.to_string(),
                params: Value::Null,
            }))
            .expect("shutdown");
        loop {
            let message = client_connection
                .receiver
                .recv_timeout(std::time::Duration::from_secs(2))
                .expect("shutdown response");
            if matches!(message, Message::Response(ref response) if response.id == RequestId::from("shutdown".to_owned()))
            {
                break;
            }
        }
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::Exit.to_string(),
                params: Value::Null,
            }))
            .expect("exit");
        server
            .join()
            .expect("server thread")
            .expect("server result");
    }

    #[test]
    fn rapid_ordered_changes_publish_only_the_latest_diagnostics() {
        let (first_started, first_receiver) = crossbeam_channel::bounded(1);
        let database = Arc::new(RapidMutationDatabase {
            first_started,
            gate: Arc::new((StdMutex::new(false), Condvar::new())),
            generation: AtomicU64::new(0),
            changes: AtomicU64::new(0),
        });
        let (server_connection, client_connection) = Connection::memory();
        let database_for_state: Arc<dyn IdeDatabase> = database.clone();
        let state = ServerState::new(database_for_state);
        let state_for_test = state.clone();
        let server = thread::spawn(move || run_connection(server_connection, state));
        client_connection
            .sender
            .send(Message::Request(Request {
                id:     RequestId::from("initialize".to_owned()),
                method: lsp::LspRequestMethod::Initialize.to_string(),
                params: json!({
                    "processId": null,
                    "rootUri": null,
                    "workspaceFolders": [],
                    "capabilities": { "general": { "positionEncodings": ["utf-16"] } }
                }),
            }))
            .expect("initialize");
        let _ = client_connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("initialize response");
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::Initialized.to_string(),
                params: Value::Null,
            }))
            .expect("initialized");
        let uri = "file:///rapid.nss";
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::TextDocumentDidOpen.to_string(),
                params: json!({
                    "textDocument": {
                        "uri": uri,
                        "languageId": "nwscript",
                        "version": 1,
                        "text": "void main() {}"
                    }
                }),
            }))
            .expect("open");
        let _ = client_connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("initial diagnostics");
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::TextDocumentDidChange.to_string(),
                params: json!({
                    "textDocument": { "uri": uri, "version": 2 },
                    "contentChanges": [{ "text": "void main() { int first; }" }]
                }),
            }))
            .expect("first change");
        first_receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("first change started");
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::TextDocumentDidChange.to_string(),
                params: json!({
                    "textDocument": { "uri": uri, "version": 3 },
                    "contentChanges": [{ "text": "void main() { int second; }" }]
                }),
            }))
            .expect("second change while first is slow");
        let second_scope = MutationScope::Document(DocumentId::new(uri));
        let queued_second = (0..200).any(|_| {
            let queued = state_for_test
                .latest_mutations
                .lock()
                .expect("latest mutations")
                .get(&second_scope)
                .copied()
                == Some(3);
            if !queued {
                thread::sleep(std::time::Duration::from_millis(1));
            }
            queued
        });
        assert!(queued_second, "second change was not queued before release");
        database.release();

        let latest = loop {
            let message = client_connection
                .receiver
                .recv_timeout(std::time::Duration::from_secs(2))
                .expect("latest diagnostics");
            let Message::Notification(notification) = message else {
                continue;
            };
            if notification.method
                != lsp::LspNotificationMethod::TextDocumentPublishDiagnostics.to_string()
            {
                continue;
            }
            break serde_json::from_value::<lsp::PublishDiagnosticsParams>(notification.params)
                .expect("typed diagnostics");
        };
        assert_eq!(latest.diagnostics.len(), 1);
        assert!(matches!(
            &latest.diagnostics[0].message,
            lsp::Message::String(message) if message == "generation 3"
        ));

        client_connection
            .sender
            .send(Message::Request(Request {
                id:     RequestId::from("shutdown".to_owned()),
                method: lsp::LspRequestMethod::Shutdown.to_string(),
                params: Value::Null,
            }))
            .expect("shutdown");
        loop {
            let message = client_connection
                .receiver
                .recv_timeout(std::time::Duration::from_secs(2))
                .expect("shutdown response");
            if matches!(message, Message::Response(ref response) if response.id == RequestId::from("shutdown".to_owned()))
            {
                break;
            }
        }
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::Exit.to_string(),
                params: Value::Null,
            }))
            .expect("exit");
        server
            .join()
            .expect("server thread")
            .expect("server result");
    }

    #[test]
    fn advertised_protocol_requests_have_typed_routes() {
        let (database, _folder_events) = feature_database();
        let state = ServerState::new(database);
        let position = json!({
            "textDocument": { "uri": "file:///feature.nss" },
            "position": { "line": 0, "character": 0 }
        });
        let range = json!({
            "start": { "line": 0, "character": 0 },
            "end": { "line": 0, "character": 3 }
        });
        let call_item = json!({
            "name": "feature",
            "kind": 12,
            "uri": "file:///feature.nss",
            "range": range.clone(),
            "selectionRange": {
                "start": { "line": 0, "character": 1 },
                "end": { "line": 0, "character": 3 }
            },
            "data": "call-feature"
        });
        let requests = [
            (
                lsp::LspRequestMethod::TextDocumentSignatureHelp,
                position.clone(),
            ),
            (lsp::LspRequestMethod::TextDocumentHover, position.clone()),
            (
                lsp::LspRequestMethod::TextDocumentDeclaration,
                position.clone(),
            ),
            (
                lsp::LspRequestMethod::TextDocumentDefinition,
                position.clone(),
            ),
            (
                lsp::LspRequestMethod::TextDocumentImplementation,
                position.clone(),
            ),
            (
                lsp::LspRequestMethod::TextDocumentTypeDefinition,
                position.clone(),
            ),
            (
                lsp::LspRequestMethod::TextDocumentReferences,
                json!({
                    "textDocument": { "uri": "file:///feature.nss" },
                    "position": { "line": 0, "character": 0 },
                    "context": { "includeDeclaration": true }
                }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentDocumentHighlight,
                position.clone(),
            ),
            (
                lsp::LspRequestMethod::TextDocumentRename,
                json!({
                    "textDocument": { "uri": "file:///feature.nss" },
                    "position": { "line": 0, "character": 0 },
                    "newName": "renamed"
                }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentDocumentSymbol,
                json!({ "textDocument": { "uri": "file:///feature.nss" } }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentDocumentLink,
                json!({ "textDocument": { "uri": "file:///feature.nss" } }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentCodeLens,
                json!({ "textDocument": { "uri": "file:///feature.nss" } }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentPrepareCallHierarchy,
                position.clone(),
            ),
            (
                lsp::LspRequestMethod::CallHierarchyIncomingCalls,
                json!({ "item": call_item.clone() }),
            ),
            (
                lsp::LspRequestMethod::CallHierarchyOutgoingCalls,
                json!({ "item": call_item }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentCodeAction,
                json!({
                    "textDocument": { "uri": "file:///feature.nss" },
                    "range": range.clone(),
                    "context": { "diagnostics": [] }
                }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentInlayHint,
                json!({ "textDocument": { "uri": "file:///feature.nss" }, "range": range.clone() }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentFoldingRange,
                json!({ "textDocument": { "uri": "file:///feature.nss" } }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentSelectionRange,
                json!({
                    "textDocument": { "uri": "file:///feature.nss" },
                    "positions": [{ "line": 0, "character": 0 }]
                }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentFormatting,
                json!({
                    "textDocument": { "uri": "file:///feature.nss" },
                    "options": { "tabSize": 4, "insertSpaces": true }
                }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentRangeFormatting,
                json!({
                    "textDocument": { "uri": "file:///feature.nss" },
                    "range": range.clone(),
                    "options": { "tabSize": 4, "insertSpaces": true }
                }),
            ),
            (
                lsp::LspRequestMethod::TextDocumentOnTypeFormatting,
                json!({
                    "textDocument": { "uri": "file:///feature.nss" },
                    "position": { "line": 0, "character": 0 },
                    "ch": "}",
                    "options": { "tabSize": 4, "insertSpaces": true }
                }),
            ),
        ];
        for (index, (method, params)) in requests.into_iter().enumerate() {
            let response = dispatch_request(
                &state,
                &Request {
                    id: RequestId::from(index as i32),
                    method: method.to_string(),
                    params,
                },
                &CancellationToken::default(),
            );
            assert!(
                response.response_result.is_ok(),
                "{} returned {:?}",
                method,
                response.response_result
            );

            // Every route is checked against the generated protocol type for
            // its response.  A JSON shape that merely looks plausible to a
            // human is not sufficient: clients deserialize these exact
            // structures and reject malformed optional/union fields.
            let result = response.response_result.expect("successful route result");
            match method {
                lsp::LspRequestMethod::TextDocumentSignatureHelp => {
                    let _: Option<lsp::SignatureHelp> =
                        serde_json::from_value(result).expect("signature help response");
                }
                lsp::LspRequestMethod::TextDocumentHover => {
                    let _: Option<lsp::Hover> =
                        serde_json::from_value(result).expect("hover response");
                }
                lsp::LspRequestMethod::TextDocumentDeclaration
                | lsp::LspRequestMethod::TextDocumentDefinition
                | lsp::LspRequestMethod::TextDocumentImplementation
                | lsp::LspRequestMethod::TextDocumentTypeDefinition
                | lsp::LspRequestMethod::TextDocumentReferences => {
                    let _: Vec<lsp::Location> =
                        serde_json::from_value(result).expect("location response");
                }
                lsp::LspRequestMethod::TextDocumentDocumentHighlight => {
                    let _: Vec<lsp::DocumentHighlight> =
                        serde_json::from_value(result).expect("document highlight response");
                }
                lsp::LspRequestMethod::TextDocumentRename => {
                    let _: lsp::WorkspaceEdit =
                        serde_json::from_value(result).expect("rename response");
                }
                lsp::LspRequestMethod::TextDocumentDocumentSymbol => {
                    let _: Vec<lsp::DocumentSymbol> =
                        serde_json::from_value(result).expect("document symbol response");
                }
                lsp::LspRequestMethod::TextDocumentDocumentLink => {
                    let _: Vec<lsp::DocumentLink> =
                        serde_json::from_value(result).expect("document link response");
                }
                lsp::LspRequestMethod::TextDocumentCodeLens => {
                    let lenses: Vec<lsp::CodeLens> =
                        serde_json::from_value(result).expect("code lens response");
                    assert_eq!(lenses.len(), 1);
                    assert!(lenses[0].command.is_none());
                }
                lsp::LspRequestMethod::TextDocumentPrepareCallHierarchy => {
                    let items: Vec<lsp::CallHierarchyItem> =
                        serde_json::from_value(result).expect("call hierarchy response");
                    assert_eq!(items.len(), 1);
                    assert_eq!(items[0].kind, lsp::SymbolKind::Function);
                    assert_eq!(items[0].selection_range.start.character, 1);
                    assert_eq!(items[0].data, Some(json!("call-feature")));
                }
                lsp::LspRequestMethod::CallHierarchyIncomingCalls => {
                    let calls: Vec<lsp::CallHierarchyIncomingCall> =
                        serde_json::from_value(result).expect("incoming calls response");
                    assert_eq!(calls.len(), 1);
                    assert_eq!(calls[0].from.kind, lsp::SymbolKind::Function);
                    assert_eq!(calls[0].from.selection_range.start.character, 1);
                    assert_eq!(calls[0].from.data, Some(json!("call-feature")));
                }
                lsp::LspRequestMethod::CallHierarchyOutgoingCalls => {
                    let calls: Vec<lsp::CallHierarchyOutgoingCall> =
                        serde_json::from_value(result).expect("outgoing calls response");
                    assert_eq!(calls.len(), 1);
                    assert_eq!(calls[0].to.kind, lsp::SymbolKind::Function);
                    assert_eq!(calls[0].to.selection_range.start.character, 1);
                    assert_eq!(calls[0].to.data, Some(json!("call-feature")));
                }
                lsp::LspRequestMethod::TextDocumentCodeAction => {
                    let _: Option<Vec<lsp::CodeActionResponse>> =
                        serde_json::from_value(result).expect("code action response");
                }
                lsp::LspRequestMethod::TextDocumentInlayHint => {
                    let _: Vec<lsp::InlayHint> =
                        serde_json::from_value(result).expect("inlay hint response");
                }
                lsp::LspRequestMethod::TextDocumentFoldingRange => {
                    let _: Vec<lsp::FoldingRange> =
                        serde_json::from_value(result).expect("folding range response");
                }
                lsp::LspRequestMethod::TextDocumentSelectionRange => {
                    let _: Vec<lsp::SelectionRange> =
                        serde_json::from_value(result).expect("selection range response");
                }
                lsp::LspRequestMethod::TextDocumentFormatting
                | lsp::LspRequestMethod::TextDocumentRangeFormatting
                | lsp::LspRequestMethod::TextDocumentOnTypeFormatting => {
                    let _: Vec<lsp::TextEdit> =
                        serde_json::from_value(result).expect("formatting response");
                }
                _ => unreachable!("untyped route added to this table: {method}"),
            }
        }
    }

    #[test]
    fn call_hierarchy_wire_conversion_preserves_context_and_symbol_kind() {
        let item = CallHierarchyItem {
            name:            "OnEvent".to_owned(),
            kind:            SymbolKind::Event,
            location:        Location {
                document: DocumentId::new("file:///events.nss"),
                range:    Range::new(Position::new(2, 0), Position::new(2, 20)),
            },
            selection_range: Range::new(Position::new(2, 4), Position::new(2, 11)),
            detail:          Some("event OnEvent()".to_owned()),
            data:            Some(OpaqueId::new("root-context:7")),
        };
        let value = call_item_json(&item).expect("call hierarchy item JSON");
        let wire: lsp::CallHierarchyItem =
            serde_json::from_value(value).expect("generated call hierarchy item");
        assert_eq!(wire.kind, lsp::SymbolKind::Event);
        assert_eq!(wire.selection_range.start.character, 4);
        assert_eq!(wire.data, Some(json!("root-context:7")));

        let round_trip = call_item_from_lsp(wire).expect("call hierarchy item round trip");
        assert_eq!(round_trip.kind, SymbolKind::Event);
        assert_eq!(round_trip.selection_range.start.character, 4);
        assert_eq!(
            round_trip.data.as_ref().map(OpaqueId::as_str),
            Some("root-context:7")
        );
    }

    #[test]
    fn workspace_folder_changes_are_transactional_and_report_progress() {
        let (database, folder_receiver) = feature_database();
        let (server_connection, client_connection) = Connection::memory();
        let state = ServerState::new(database);
        let server = thread::spawn(move || run_connection(server_connection, state));

        client_connection
            .sender
            .send(Message::Request(Request {
                id:     RequestId::from("initialize".to_owned()),
                method: lsp::LspRequestMethod::Initialize.to_string(),
                params: json!({
                    "processId": null,
                    "rootUri": null,
                    "workspaceFolders": [],
                    "capabilities": {
                        "general": { "positionEncodings": ["utf-16"] },
                        "window": { "workDoneProgress": true }
                    }
                }),
            }))
            .expect("initialize");
        let initialized = client_connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("initialize response");
        assert!(matches!(
            initialized,
            Message::Response(response) if response.response_result.is_ok()
        ));

        // `lsp-server::Connection::initialize_finish` consumes the client's
        // initialized notification before the main message loop starts.  A
        // workspace-folder notification sent before it is therefore a
        // protocol error (and would make the server disconnect while this
        // test waits for the transactional update).
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::Initialized.to_string(),
                params: json!({}),
            }))
            .expect("initialized");

        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::WorkspaceDidChangeWorkspaceFolders.to_string(),
                params: json!({
                    "event": {
                        "added": [{ "uri": "file:///workspace-a", "name": "a" }],
                        "removed": []
                    }
                }),
            }))
            .expect("folder change");
        let event = folder_receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("folder event");
        assert_eq!(event.added.len(), 1);
        let mut progress_messages = Vec::new();
        while progress_messages.len() < 2 {
            let message = client_connection
                .receiver
                .recv_timeout(std::time::Duration::from_secs(2))
                .expect("progress notification");
            if let Message::Notification(notification) = message
                && notification.method == lsp::LspNotificationMethod::Progress.to_string()
            {
                progress_messages.push(notification);
            }
        }
        let values = progress_messages
            .iter()
            .map(|notification| {
                serde_json::from_value::<lsp::ProgressParams>(notification.params.clone())
                    .expect("typed progress")
            })
            .collect::<Vec<_>>();
        assert!(values.iter().any(|params| {
            serde_json::from_value::<lsp::WorkDoneProgressBegin>(params.value.clone()).is_ok()
        }));
        assert!(values.iter().any(|params| {
            serde_json::from_value::<lsp::WorkDoneProgressEnd>(params.value.clone()).is_ok()
        }));

        client_connection
            .sender
            .send(Message::Request(Request {
                id:     RequestId::from("shutdown".to_owned()),
                method: lsp::LspRequestMethod::Shutdown.to_string(),
                params: Value::Null,
            }))
            .expect("shutdown");
        let _ = client_connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("shutdown response");
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::Exit.to_string(),
                params: Value::Null,
            }))
            .expect("exit");
        server
            .join()
            .expect("server thread")
            .expect("server result");
    }

    #[test]
    fn memory_transport_initializes_watches_syncs_and_shuts_down() {
        let (server_connection, client_connection) = Connection::memory();
        let state = ServerState::new(Arc::new(TestDatabase {
            generation:     AtomicU64::new(0),
            disk_events:    crossbeam_channel::unbounded().0,
            snapshot_calls: AtomicU64::new(0),
        }));
        let server = thread::spawn(move || run_connection(server_connection, state));

        let initialize_params = json!({
            "processId": null,
            "rootUri": null,
            "capabilities": {
                "general": { "positionEncodings": ["utf-16"] },
                "workspace": {
                    "didChangeWatchedFiles": { "dynamicRegistration": true }
                }
            },
            "workspaceFolders": []
        });
        let parsed_initialize: lsp::InitializeParams =
            serde_json::from_value(initialize_params.clone()).expect("initialize params");
        assert_eq!(
            parsed_initialize
                .capabilities
                .workspace
                .as_ref()
                .and_then(|workspace| workspace.did_change_watched_files.as_ref())
                .and_then(|watched| watched.dynamic_registration),
            Some(true)
        );
        client_connection
            .sender
            .send(Message::Request(Request {
                id:     RequestId::from(1),
                method: lsp::LspRequestMethod::Initialize.to_string(),
                params: initialize_params,
            }))
            .expect("send initialize");
        let initialize_response = client_connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("initialize response");
        let Message::Response(initialize_response) = initialize_response else {
            panic!("expected initialize response");
        };
        assert!(initialize_response.response_result.is_ok());
        assert_eq!(
            initialize_response
                .response_result
                .as_ref()
                .ok()
                .and_then(|result| result.get("capabilities"))
                .and_then(|capabilities| capabilities.get("hoverProvider")),
            Some(&json!(true))
        );

        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::Initialized.to_string(),
                params: json!({}),
            }))
            .expect("send initialized");
        let registration = client_connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("watch registration");
        let Message::Request(registration) = registration else {
            panic!("expected registerCapability request");
        };
        assert_eq!(
            registration.method,
            lsp::LspRequestMethod::ClientRegisterCapability.to_string()
        );
        let watchers = registration
            .params
            .get("registrations")
            .and_then(Value::as_array)
            .and_then(|registrations| registrations.first())
            .and_then(|registration| registration.get("registerOptions"))
            .and_then(|options| options.get("watchers"))
            .and_then(Value::as_array)
            .expect("watched-file registration options");
        assert_eq!(
            watchers
                .iter()
                .filter_map(|watcher| watcher.get("globPattern"))
                .filter_map(Value::as_str)
                .collect::<Vec<_>>(),
            vec!["**/*.nss", "**/nwpkg.toml", "**/nwpkg.lock"]
        );
        assert!(watchers.iter().all(|watcher| {
            watcher
                .get("kind")
                .is_some_and(|kind| kind.as_u64() == Some(7))
        }));

        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::TextDocumentDidOpen.to_string(),
                params: json!({
                    "textDocument": {
                        "uri": "file:///tmp/nwlsp-test.nss",
                        "languageId": "nwscript",
                        "version": 1,
                        "text": "int x;"
                    }
                }),
            }))
            .expect("send didOpen");
        let diagnostics = client_connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("diagnostics");
        let Message::Notification(diagnostics) = diagnostics else {
            panic!("expected diagnostics notification");
        };
        assert_eq!(
            diagnostics.method,
            lsp::LspNotificationMethod::TextDocumentPublishDiagnostics.to_string()
        );

        client_connection
            .sender
            .send(Message::Request(Request {
                id:     RequestId::from(2),
                method: lsp::LspRequestMethod::Shutdown.to_string(),
                params: Value::Null,
            }))
            .expect("send shutdown");
        let shutdown_response = client_connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("shutdown response");
        assert!(
            matches!(shutdown_response, Message::Response(response) if response.response_result.is_ok())
        );
        client_connection
            .sender
            .send(Message::Request(Request {
                id:     RequestId::from(3),
                method: lsp::LspRequestMethod::TextDocumentHover.to_string(),
                params: json!({}),
            }))
            .expect("send post-shutdown request");
        let post_shutdown = client_connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("post-shutdown response");
        assert!(matches!(
            post_shutdown,
            Message::Response(response) if response.response_result.as_ref().is_err_and(|error| error.code == -32600)
        ));
        client_connection
            .sender
            .send(Message::Notification(Notification {
                method: lsp::LspNotificationMethod::Exit.to_string(),
                params: Value::Null,
            }))
            .expect("send exit");
        server
            .join()
            .expect("server thread")
            .expect("server result");
    }

    #[test]
    fn fallback_watcher_is_used_without_dynamic_client_registration() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = Url::from_directory_path(directory.path()).expect("root URI");
        let (disk_events, disk_events_receiver) = crossbeam_channel::unbounded();
        let state = ServerState::new(Arc::new(TestDatabase {
            generation: AtomicU64::new(0),
            disk_events,
            snapshot_calls: AtomicU64::new(0),
        }));
        state.set_initialization(Initialization {
            workspace_roots:       vec![DocumentId::new(root.to_string())],
            position_encoding:     PositionEncoding::Utf16,
            dynamic_file_watching: false,
            work_done_progress:    false,
        });
        let (output, _receiver) = crossbeam_channel::unbounded();
        let executor = WorkExecutor::new(&state, &output).expect("worker pool");
        let watcher = FallbackWatcher::new(&state, &executor)
            .expect("watcher setup")
            .expect("fallback watcher");
        let manifest = directory.path().join("nwpkg.toml");
        std::fs::write(&manifest, "[project]\n").expect("create manifest");
        let created = disk_events_receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("fallback watcher create event");
        assert!(matches!(
            created,
            DiskChangeKind::Created | DiskChangeKind::Changed
        ));
        std::fs::remove_file(&manifest).expect("remove manifest");
        let deleted = disk_events_receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("fallback watcher deletion event");
        assert_eq!(deleted, DiskChangeKind::Deleted);
        drop(watcher);
        drop(executor);
    }
}
