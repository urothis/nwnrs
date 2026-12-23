//! Query an immutable [`crate::Analysis`] snapshot for language features.
//! [`crate::analysis`] tracks changes and [`crate::syntax`] builds the Rowan
//! tree.

use std::{collections::BTreeMap, fmt, path::Path, sync::Arc};

/// Stable identity for one physical or virtual source document.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DocumentId(
    /// URI or other stable client-facing document identifier.
    pub String,
);

impl DocumentId {
    /// Construct an identifier from a URI-like value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Borrow the underlying identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for DocumentId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for DocumentId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Stable opaque identity carried between an initial IDE query and a
/// follow-up resolve request.
///
/// The identity is analysis-owned. The protocol layer serializes it as
/// opaque `data` and never derives meaning from its contents.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct OpaqueId(
    /// Analysis-owned identity text.
    pub String,
);

impl OpaqueId {
    /// Construct an opaque identity.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Borrow the identity text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DocumentId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A UTF-16 editor position. Analysis implementations must perform any
/// Windows-1252/UTF-8 conversion before constructing this value.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct Position {
    /// Zero-based line number.
    pub line:      u32,
    /// Zero-based UTF-16 code-unit column.
    pub character: u32,
}

impl Position {
    /// Construct a position.
    pub const fn new(line: u32, character: u32) -> Self {
        Self {
            line,
            character,
        }
    }
}

/// A half-open UTF-16 range.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Range {
    /// Start position, inclusive.
    pub start: Position,
    /// End position, exclusive.
    pub end:   Position,
}

impl Range {
    /// Construct a half-open range.
    pub const fn new(start: Position, end: Position) -> Self {
        Self {
            start,
            end,
        }
    }

    /// Return whether a position is inside the range.
    pub fn contains(&self, position: Position) -> bool {
        self.start <= position && position < self.end
    }
}

/// A source edit expressed in client coordinates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextEdit {
    /// Range to replace.
    pub range:    Range,
    /// Replacement text.
    pub new_text: String,
}

/// Client formatting preferences passed through the protocol-neutral IDE API.
///
/// The LSP transport converts its generated formatting-options DTO into this
/// value. Keeping the type here prevents a protocol client from silently losing
/// indentation preferences while keeping syntax formatting independent of
/// `lsp-types`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FormattingOptions {
    /// Number of spaces represented by one indentation level.
    pub tab_size:      u32,
    /// Insert spaces instead of tab characters for indentation.
    pub insert_spaces: bool,
}

impl Default for FormattingOptions {
    fn default() -> Self {
        Self {
            tab_size:      4,
            insert_spaces: true,
        }
    }
}

/// A complete or ranged document change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContentChange {
    /// Changed range, or `None` for a complete replacement.
    pub range: Option<Range>,
    /// New source text.
    pub text:  String,
}

/// A document update delivered to an analysis database.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocumentUpdate {
    /// Document being updated.
    pub id:      DocumentId,
    /// Monotonic client version.
    pub version: i64,
    /// Ordered changes to apply.
    pub changes: Vec<ContentChange>,
}

/// Kind of physical-file event delivered by a workspace watcher.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiskChangeKind {
    /// A file was created or became visible to the workspace.
    Created,
    /// A visible file changed on disk.
    Changed,
    /// A file was removed from disk.
    Deleted,
}

/// A diagnostic severity independent from a protocol enum.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Severity {
    /// An error.
    Error,
    /// A warning.
    Warning,
    /// Informational message.
    Information,
    /// Non-blocking hint.
    Hint,
}

/// Syntax, semantic, package, encoding, or compiler diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    /// Source range.
    pub range:    Range,
    /// Diagnostic severity.
    pub severity: Severity,
    /// Stable diagnostic code.
    pub code:     String,
    /// Human-readable message.
    pub message:  String,
    /// Producing subsystem.
    pub source:   String,
}

/// A source location.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Location {
    /// Containing document.
    pub document: DocumentId,
    /// Location range.
    pub range:    Range,
}

/// The language-level category of a declaration.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SymbolKind {
    /// A file.
    File,
    /// A module.
    Module,
    /// A namespace.
    Namespace,
    /// A package.
    Package,
    /// A class.
    Class,
    /// A method.
    Method,
    /// A property.
    Property,
    /// A field.
    Field,
    /// A constructor.
    Constructor,
    /// An enumeration.
    Enum,
    /// An interface.
    Interface,
    /// A function.
    Function,
    /// A variable.
    Variable,
    /// A constant.
    Constant,
    /// A string value.
    String,
    /// A numeric value.
    Number,
    /// A boolean value.
    Boolean,
    /// An array.
    Array,
    /// An object.
    Object,
    /// An object key.
    Key,
    /// A null value.
    Null,
    /// An enum member.
    EnumMember,
    /// A struct.
    Struct,
    /// An authored event.
    Event,
    /// A preprocessor macro.
    Macro,
    /// A type alias.
    TypeAlias,
    /// An include directive.
    Include,
}

/// A declaration returned from document/workspace symbol queries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Symbol {
    /// Display name.
    pub name:            String,
    /// Symbol category.
    pub kind:            SymbolKind,
    /// Declaration location.
    pub location:        Location,
    /// Identifier selection range.
    pub selection_range: Range,
    /// Optional declaration detail.
    pub detail:          Option<String>,
    /// Nested declarations.
    pub children:        Vec<Symbol>,
}

/// A completion candidate.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum CompletionKind {
    /// Plain text.
    Text,
    /// Method.
    Method,
    /// Function.
    Function,
    /// Constructor.
    Constructor,
    /// Field.
    Field,
    /// Variable.
    Variable,
    /// Class.
    Class,
    /// Interface.
    Interface,
    /// Module.
    Module,
    /// Property.
    Property,
    /// Unit.
    Unit,
    /// Value.
    Value,
    /// Enum.
    Enum,
    /// Language keyword.
    Keyword,
    /// Snippet.
    Snippet,
    /// Constant.
    Constant,
    /// Struct.
    Struct,
    /// Event.
    Event,
    /// Macro.
    Macro,
    /// Type.
    Type,
}

/// A completion candidate returned by analysis.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Completion {
    /// Completion label.
    pub label:         String,
    /// Completion category.
    pub kind:          CompletionKind,
    /// Optional type/signature detail.
    pub detail:        Option<String>,
    /// Optional documentation.
    pub documentation: Option<String>,
    /// Optional insertion text.
    pub insert_text:   Option<String>,
    /// Optional sort key.
    pub sort_text:     Option<String>,
    /// Optional filtering text.
    pub filter_text:   Option<String>,
    /// Optional replacement edit.
    pub text_edit:     Option<TextEdit>,
    /// Stable identity used by completion resolution.
    pub data:          Option<OpaqueId>,
}

/// A workspace symbol with optional deferred-resolution identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceSymbol {
    /// Symbol data returned by the initial workspace query.
    pub symbol: Symbol,
    /// Stable identity used by workspace-symbol resolution.
    pub data:   Option<OpaqueId>,
}

/// The safe range and optional placeholder returned by rename preparation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenamePreparation {
    /// Identifier range that may be renamed.
    pub range:       Range,
    /// Suggested replacement text, when known.
    pub placeholder: Option<String>,
}

/// A callable signature.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Signature {
    /// Display label.
    pub label:            String,
    /// Optional documentation.
    pub documentation:    Option<String>,
    /// Parameter labels.
    pub parameters:       Vec<String>,
    /// Active parameter index.
    pub active_parameter: Option<u32>,
}

/// Hover information.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hover {
    /// Markdown or plain-text contents.
    pub contents: String,
    /// Optional highlighted symbol range.
    pub range:    Option<Range>,
}

/// Semantic-token span.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemanticToken {
    /// Token range.
    pub range:      Range,
    /// Legend token type.
    pub token_type: String,
    /// Legend token modifiers.
    pub modifiers:  Vec<String>,
}

/// The category of an inlay hint.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum InlayHintKind {
    /// A type annotation.
    Type,
    /// A parameter name.
    Parameter,
}

/// An editor inlay hint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InlayHint {
    /// Hint position.
    pub position:             Position,
    /// Display label.
    pub label:                String,
    /// Optional category.
    pub kind:                 Option<InlayHintKind>,
    /// Whether a parameter-name hint precedes a literal argument.
    ///
    /// This metadata stays protocol-neutral so the server can implement the
    /// `parameterNames = "literals"` presentation policy without reparsing
    /// NWScript at the transport boundary.
    pub parameter_is_literal: bool,
    /// Add left padding.
    pub padding_left:         bool,
    /// Add right padding.
    pub padding_right:        bool,
}

/// A foldable source range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FoldingRange {
    /// Fold range.
    pub range:          Range,
    /// Optional protocol fold category.
    pub kind:           Option<String>,
    /// Optional collapsed preview.
    pub collapsed_text: Option<String>,
}

/// A nested selection expansion range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionRange {
    /// Current selection range.
    pub range:  Range,
    /// Next enclosing selection.
    pub parent: Option<Box<SelectionRange>>,
}

/// A navigable include/document link.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocumentLink {
    /// Source range of the link.
    pub range:   Range,
    /// Resolved target, if available.
    pub target:  Option<DocumentId>,
    /// Optional tooltip.
    pub tooltip: Option<String>,
}

/// A command executable by the client.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Command {
    /// User-visible title.
    pub title:     String,
    /// Command identifier.
    pub command:   String,
    /// String arguments.
    pub arguments: Vec<String>,
}

/// A reference-count or action code lens.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodeLens {
    /// Lens source range.
    pub range:   Range,
    /// User-visible title.
    pub title:   String,
    /// Optional client command.
    pub command: Option<Command>,
}

/// Result of executing an analysis-owned IDE command.
///
/// Commands are modeled as a small protocol-neutral sum type. The LSP server
/// may serialize the result as JSON, while another editor adapter can consume
/// the same locations without importing LSP types.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandResult {
    /// Source locations selected by a navigation/action command.
    Locations(Vec<Location>),
}

/// A source action and its workspace edits.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodeAction {
    /// User-visible title.
    pub title:       String,
    /// Optional action kind.
    pub kind:        Option<String>,
    /// Diagnostics addressed by this action.
    pub diagnostics: Vec<Diagnostic>,
    /// Edits grouped by document.
    pub edits:       BTreeMap<DocumentId, Vec<TextEdit>>,
    /// Optional command.
    pub command:     Option<Command>,
}

/// A callable declaration in a call hierarchy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CallHierarchyItem {
    /// Display name.
    pub name:            String,
    /// Symbol category.
    pub kind:            SymbolKind,
    /// Declaration location.
    pub location:        Location,
    /// Range selected/revealed for this item, distinct from its enclosing
    /// declaration location.
    pub selection_range: Range,
    /// Optional signature/detail.
    pub detail:          Option<String>,
    /// Analysis-owned identity preserved through call-hierarchy requests.
    pub data:            Option<OpaqueId>,
}

/// Calls grouped by their originating item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CallHierarchyCall {
    /// Origin item for incoming calls, target item for outgoing adapters.
    pub from:        CallHierarchyItem,
    /// Source ranges where calls occur.
    pub from_ranges: Vec<Range>,
}

/// Feature switches derived from the actual analysis adapter. The server uses
/// this set when constructing `initialize`; unsupported endpoints are never
/// advertised merely because a DTO exists.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IdeCapabilities {
    /// Completion support.
    pub completion:               bool,
    /// Completion-item resolution support.
    pub completion_resolve:       bool,
    /// Signature-help support.
    pub signature_help:           bool,
    /// Hover support.
    pub hover:                    bool,
    /// Declaration support.
    pub declaration:              bool,
    /// Definition support.
    pub definition:               bool,
    /// Implementation support.
    pub implementation:           bool,
    /// Type-definition support.
    pub type_definition:          bool,
    /// Reference support.
    pub references:               bool,
    /// Document-highlight support.
    pub document_highlight:       bool,
    /// Rename support.
    pub rename:                   bool,
    /// Safe rename preparation support.
    pub prepare_rename:           bool,
    /// Document-symbol support.
    pub document_symbols:         bool,
    /// Workspace-symbol support.
    pub workspace_symbols:        bool,
    /// Workspace-symbol resolution support.
    pub workspace_symbol_resolve: bool,
    /// Document-link support.
    pub document_links:           bool,
    /// Code-lens support.
    pub code_lens:                bool,
    /// Code-action support.
    pub code_actions:             bool,
    /// Semantic-token support.
    pub semantic_tokens:          bool,
    /// Inlay-hint support.
    pub inlay_hints:              bool,
    /// Folding-range support.
    pub folding_ranges:           bool,
    /// Selection-range support.
    pub selection_ranges:         bool,
    /// Formatting support.
    pub formatting:               bool,
    /// On-type formatting support.
    ///
    /// This is separate from [`Self::formatting`] because on-type formatting
    /// receives a trigger character and cursor position. An adapter must
    /// implement [`IdeSnapshot::on_type_formatting`] before this is
    /// enabled.
    pub on_type_formatting:       bool,
    /// Call-hierarchy support.
    pub call_hierarchy:           bool,
    /// Workspace-folder change notifications are handled transactionally.
    pub workspace_folders:        bool,
}

/// Position encoding selected during LSP initialization.
///
/// NWScript source positions are currently represented in UTF-16 code units
/// throughout the protocol-neutral API. Keeping the selection explicit lets an
/// adapter reject an incompatible client instead of silently misplacing edits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PositionEncoding {
    /// UTF-16 code-unit columns, the LSP default and current NWScript mode.
    Utf16,
}

/// Client/workspace information supplied during initialization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Initialization {
    /// Workspace folders advertised by the client, represented as document
    /// identifiers so the analysis layer remains independent of URI types.
    pub workspace_roots:       Vec<DocumentId>,
    /// Position encoding selected by the server.
    pub position_encoding:     PositionEncoding,
    /// Whether the client can accept dynamic watched-file registration.
    pub dynamic_file_watching: bool,
    /// Whether the client accepts work-done progress notifications.
    pub work_done_progress:    bool,
}

impl Default for Initialization {
    fn default() -> Self {
        Self {
            workspace_roots:       Vec::new(),
            position_encoding:     PositionEncoding::Utf16,
            dynamic_file_watching: false,
            work_done_progress:    false,
        }
    }
}

/// A client workspace folder independent of URI protocol types.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceFolder {
    /// Stable folder identity.
    pub uri:  DocumentId,
    /// Client-visible folder name.
    pub name: String,
}

/// An atomic workspace-folder graph update.
#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct WorkspaceFolderChange {
    /// Folders added by the client.
    pub added:   Vec<WorkspaceFolder>,
    /// Folder identities removed by the client.
    pub removed: Vec<DocumentId>,
}

/// Cooperative cancellation token passed to potentially expensive queries.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken {
    canceled: Arc<std::sync::atomic::AtomicBool>,
    /// Compiler-facing cancellation state. Keeping the canonical compiler token
    /// alongside the IDE flag lets package authorities observe an IDE
    /// request cancellation while they are inside a long-running query.
    compiler: nwscript::CancellationToken,
}

impl CancellationToken {
    /// Mark the shared operation as canceled.
    pub fn cancel(&self) {
        self.canceled
            .store(true, std::sync::atomic::Ordering::Release);
        self.compiler.cancel();
    }

    /// Return whether cancellation has been requested.
    pub fn is_canceled(&self) -> bool {
        self.canceled.load(std::sync::atomic::Ordering::Acquire) || self.compiler.is_cancelled()
    }

    /// Returns a clone of the canonical compiler cancellation token shared by
    /// this IDE request.
    #[must_use]
    pub(crate) fn compiler_token(&self) -> nwscript::CancellationToken {
        self.compiler.clone()
    }
}

/// Errors returned by the analysis/VFS adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdeError(
    /// Human-readable analysis error.
    pub String,
);

impl fmt::Display for IdeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for IdeError {}

/// Immutable analysis snapshot consumed by IDE queries.
///
/// The defaults intentionally return no result. An adapter must opt into a
/// capability and implement its corresponding query; this makes it impossible
/// for the protocol layer to accidentally expose a name-only fallback.
pub trait IdeSnapshot: Send + Sync {
    /// Return the operations supported by this snapshot.
    fn capabilities(&self) -> IdeCapabilities;
    /// Return the snapshot generation.
    fn generation(&self) -> u64 {
        0
    }
    /// Query diagnostics for one document.
    fn diagnostics(
        &self,
        _document: &DocumentId,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Diagnostic>, IdeError> {
        Ok(Vec::new())
    }
    /// Query diagnostics for an nwpkg.toml document.
    ///
    /// Manifest semantics remain in the package/analysis authority rather
    /// than in the LSP transport. Adapters that do not support manifests
    /// retain the conservative empty default.
    fn manifest_diagnostics(
        &self,
        _document: &DocumentId,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Diagnostic>, IdeError> {
        Ok(Vec::new())
    }
    /// Query completion candidates.
    fn completion(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Completion>, IdeError> {
        Ok(Vec::new())
    }
    /// Query nwpkg.toml completion candidates.
    fn manifest_completion(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Completion>, IdeError> {
        Ok(Vec::new())
    }
    /// Resolve deferred completion documentation/details.
    fn resolve_completion(
        &self,
        _completion: &Completion,
        _cancellation: &CancellationToken,
    ) -> Result<Option<Completion>, IdeError> {
        Ok(None)
    }
    /// Query callable signature help.
    fn signature_help(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Option<Signature>, IdeError> {
        Ok(None)
    }
    /// Query hover information.
    fn hover(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Option<Hover>, IdeError> {
        Ok(None)
    }
    /// Query nwpkg.toml schema hover information.
    fn manifest_hover(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Option<Hover>, IdeError> {
        Ok(None)
    }
    /// Query declaration locations.
    fn declarations(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        Ok(Vec::new())
    }
    /// Query definition locations.
    fn definitions(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        Ok(Vec::new())
    }
    /// Query nwpkg.toml path/dependency definitions.
    fn manifest_definitions(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        Ok(Vec::new())
    }
    /// Query implementation locations.
    fn implementations(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        Ok(Vec::new())
    }
    /// Query type-definition locations.
    fn type_definitions(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        Ok(Vec::new())
    }
    /// Query references to a symbol.
    fn references(
        &self,
        _document: &DocumentId,
        _position: Position,
        _include_declaration: bool,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Location>, IdeError> {
        Ok(Vec::new())
    }
    /// Query same-document highlights.
    fn document_highlights(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Range>, IdeError> {
        Ok(Vec::new())
    }
    /// Validate and construct a workspace rename.
    fn rename(
        &self,
        _document: &DocumentId,
        _position: Position,
        _new_name: &str,
        _cancellation: &CancellationToken,
    ) -> Result<BTreeMap<DocumentId, Vec<TextEdit>>, IdeError> {
        Ok(BTreeMap::new())
    }
    /// Validate a rename target before applying edits.
    fn prepare_rename(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Option<RenamePreparation>, IdeError> {
        Ok(None)
    }
    /// Query hierarchical document symbols.
    fn document_symbols(
        &self,
        _document: &DocumentId,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Symbol>, IdeError> {
        Ok(Vec::new())
    }
    /// Query the nwpkg.toml document outline.
    fn manifest_document_symbols(
        &self,
        _document: &DocumentId,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<Symbol>, IdeError> {
        Ok(Vec::new())
    }
    /// Query symbols across the workspace.
    fn workspace_symbols(
        &self,
        _query: &str,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<WorkspaceSymbol>, IdeError> {
        Ok(Vec::new())
    }
    /// Resolve deferred workspace-symbol information.
    fn resolve_workspace_symbol(
        &self,
        _symbol: &WorkspaceSymbol,
        _cancellation: &CancellationToken,
    ) -> Result<Option<WorkspaceSymbol>, IdeError> {
        Ok(None)
    }
    /// Query include/document links.
    fn document_links(
        &self,
        _document: &DocumentId,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<DocumentLink>, IdeError> {
        Ok(Vec::new())
    }
    /// Query code lenses.
    fn code_lens(
        &self,
        _document: &DocumentId,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<CodeLens>, IdeError> {
        Ok(Vec::new())
    }
    /// Execute one analysis-owned command with opaque string arguments.
    ///
    /// The command name and arguments are produced by the analysis layer. A
    /// transport must not infer meaning from display text or resolve a symbol
    /// by name; unsupported commands return `None` and malformed/stale
    /// authority identities return an error.
    fn execute_command(
        &self,
        _command: &str,
        _arguments: &[String],
        _cancellation: &CancellationToken,
    ) -> Result<Option<CommandResult>, IdeError> {
        Ok(None)
    }
    /// Prepare call-hierarchy items.
    ///
    /// A physical source may participate in more than one flattened compilation
    /// root. Each contextual identity is retained as a distinct item
    /// instead of selecting an arbitrary root.
    fn call_hierarchy_prepare(
        &self,
        _document: &DocumentId,
        _position: Position,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<CallHierarchyItem>, IdeError> {
        Ok(Vec::new())
    }
    /// Query incoming calls.
    fn call_hierarchy_incoming(
        &self,
        _item: &CallHierarchyItem,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<CallHierarchyCall>, IdeError> {
        Ok(Vec::new())
    }
    /// Query outgoing calls.
    fn call_hierarchy_outgoing(
        &self,
        _item: &CallHierarchyItem,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<CallHierarchyCall>, IdeError> {
        Ok(Vec::new())
    }
    /// Query quick fixes and source actions.
    fn code_actions(
        &self,
        _document: &DocumentId,
        _diagnostics: &[Diagnostic],
        _cancellation: &CancellationToken,
    ) -> Result<Vec<CodeAction>, IdeError> {
        Ok(Vec::new())
    }
    /// Query safe nwpkg.toml quick fixes.
    fn manifest_code_actions(
        &self,
        _document: &DocumentId,
        _diagnostics: &[Diagnostic],
        _cancellation: &CancellationToken,
    ) -> Result<Vec<CodeAction>, IdeError> {
        Ok(Vec::new())
    }
    /// Query semantic tokens, optionally restricted to a range.
    fn semantic_tokens(
        &self,
        _document: &DocumentId,
        _range: Option<Range>,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<SemanticToken>, IdeError> {
        Ok(Vec::new())
    }
    /// Query inlay hints.
    fn inlay_hints(
        &self,
        _document: &DocumentId,
        _range: Option<Range>,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<InlayHint>, IdeError> {
        Ok(Vec::new())
    }
    /// Query folding ranges.
    fn folding_ranges(
        &self,
        _document: &DocumentId,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<FoldingRange>, IdeError> {
        Ok(Vec::new())
    }
    /// Query nested selection ranges.
    fn selection_ranges(
        &self,
        _document: &DocumentId,
        _positions: &[Position],
        _cancellation: &CancellationToken,
    ) -> Result<Vec<SelectionRange>, IdeError> {
        Ok(Vec::new())
    }
    /// Query safe formatting edits.
    fn formatting(
        &self,
        _document: &DocumentId,
        _range: Option<Range>,
        _options: FormattingOptions,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<TextEdit>, IdeError> {
        Ok(Vec::new())
    }
    /// Query edits for a trigger-character formatting request.
    fn on_type_formatting(
        &self,
        _document: &DocumentId,
        _position: Position,
        _trigger_character: &str,
        _options: FormattingOptions,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<TextEdit>, IdeError> {
        Ok(Vec::new())
    }
}

/// Mutable analysis owner. `snapshot` must return an immutable view and must
/// not expose a lock across query execution.
pub trait IdeDatabase: Send + Sync {
    /// Receive client/workspace initialization information.
    ///
    /// The default is a no-op for adapters that do not need workspace metadata.
    /// It is called before the server sends `initialize`'s result.
    fn initialize(&self, _initialization: &Initialization) -> Result<(), IdeError> {
        Ok(())
    }
    /// Apply an atomic workspace-folder graph update.
    fn workspace_folders_changed(
        &self,
        _change: WorkspaceFolderChange,
        _cancellation: &CancellationToken,
    ) -> Result<(), IdeError> {
        Ok(())
    }
    /// Apply a physical-file watcher event.
    ///
    /// The adapter owns disk loading, package discovery, and overlay
    /// precedence. The default is a no-op for adapters without a disk VFS.
    fn disk_changed(
        &self,
        _document: &DocumentId,
        _path: &Path,
        _cancellation: &CancellationToken,
    ) -> Result<(), IdeError> {
        Ok(())
    }
    /// Apply a physical-file deletion event.
    ///
    /// Adapters should invalidate the disk snapshot and re-run package or
    /// detached-project discovery as appropriate. The default is a no-op so
    /// adapters that do not expose a disk VFS remain valid.
    fn disk_deleted(
        &self,
        _document: &DocumentId,
        _path: &Path,
        _cancellation: &CancellationToken,
    ) -> Result<(), IdeError> {
        Ok(())
    }
    /// Apply any physical-file watcher event while preserving its kind.
    ///
    /// Adapters that need to distinguish creation from modification can
    /// override this method. The default delegates to the focused hooks so
    /// existing disk-backed adapters receive deletion events too.
    fn disk_event(
        &self,
        document: &DocumentId,
        path: &Path,
        kind: DiskChangeKind,
        cancellation: &CancellationToken,
    ) -> Result<(), IdeError> {
        match kind {
            DiskChangeKind::Deleted => self.disk_deleted(document, path, cancellation),
            DiskChangeKind::Created | DiskChangeKind::Changed => {
                self.disk_changed(document, path, cancellation)
            }
        }
    }
    /// Add or replace an open document.
    fn open(&self, document: Document, cancellation: &CancellationToken) -> Result<(), IdeError>;
    /// Apply an ordered document update.
    fn change(
        &self,
        update: DocumentUpdate,
        cancellation: &CancellationToken,
    ) -> Result<(), IdeError>;
    /// Remove an open-document overlay.
    fn close(
        &self,
        document: &DocumentId,
        cancellation: &CancellationToken,
    ) -> Result<(), IdeError>;
    /// Return an immutable snapshot for concurrent queries.
    fn snapshot(&self) -> Arc<dyn IdeSnapshot>;
}

/// A document used by `IdeDatabase::open`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Document {
    /// Document identity.
    pub id:      DocumentId,
    /// Client document version.
    pub version: i64,
    /// Complete editor text for an open document.
    pub text:    String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_defaults_are_conservative() {
        assert_eq!(IdeCapabilities::default(), IdeCapabilities::default());
        assert!(!IdeCapabilities::default().definition);
    }

    #[test]
    fn cancellation_token_is_shared_by_clones() {
        let token = CancellationToken::default();
        let clone = token.clone();
        assert!(!clone.is_canceled());
        token.cancel();
        assert!(clone.is_canceled());
    }

    #[test]
    fn ranges_use_half_open_editor_coordinates() {
        let range = Range::new(Position::new(1, 2), Position::new(1, 7));
        assert!(range.contains(Position::new(1, 2)));
        assert!(!range.contains(Position::new(1, 7)));
        assert!(!range.contains(Position::new(1, 8)));
    }
}
