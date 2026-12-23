//! Typed metadata emitted by the Rust-side NWScript declaration attributes.
//!
//! The declaration macros intentionally keep this model independent from the
//! compiler AST. A build-time family registry can inspect the model and use
//! the existing inline source builders to render source, while the original
//! Rust item remains available to the generator for any additional code it
//! wants to emit.

/// Source information attached to a declaration.
///
/// The declaration attributes only attach this value when their `source`
/// option is present. `line` and `column` are one-based when supplied by the
/// attribute; an omitted value is represented by zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NwSourceMetadata {
    /// Source path or other caller-supplied origin label.
    pub file:   &'static str,
    /// One-based source line, or zero when unavailable.
    pub line:   u32,
    /// One-based source column, or zero when unavailable.
    pub column: u32,
}

impl NwSourceMetadata {
    /// Creates source metadata with no line or column information.
    #[must_use]
    pub const fn new(file: &'static str) -> Self {
        Self {
            file,
            line: 0,
            column: 0,
        }
    }

    /// Creates source metadata with one-based line and column information.
    #[must_use]
    pub const fn with_location(file: &'static str, line: u32, column: u32) -> Self {
        Self {
            file,
            line,
            column,
        }
    }
}

/// The closed set of values that can cross the NWScript boundary.
///
/// This is semantic rather than a Rust type spelling. Family generators must
/// make decisions from this value and never by comparing the output of
/// `stringify!(T)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NwValueKind {
    /// No value. Valid only as an operation result.
    Void,
    /// An NWScript `int`.
    Int,
    /// An NWScript `float`.
    Float,
    /// An NWScript `string`.
    String,
    /// An NWScript `object`.
    Object,
    /// An NWScript `vector`.
    Vector,
    /// An NWScript `location`.
    Location,
}

impl NwValueKind {
    /// Returns the canonical NWScript spelling for this value kind.
    #[must_use]
    pub const fn nwscript_name(self) -> &'static str {
        match self {
            Self::Void => "void",
            Self::Int => "int",
            Self::Float => "float",
            Self::String => "string",
            Self::Object => "object",
            Self::Vector => "vector",
            Self::Location => "location",
        }
    }
}

/// Associates a Rust declaration type with its NWScript boundary kind.
///
/// Domain crates may implement this trait for their own validated wrappers.
/// The procedural declarations use the associated constant directly, so an
/// unsupported field type is rejected by Rust instead of being guessed from
/// text by a later generator.
pub trait NwValueType {
    /// The corresponding NWScript boundary kind.
    const NW_VALUE_KIND: NwValueKind;
}

impl NwValueType for i32 {
    const NW_VALUE_KIND: NwValueKind = NwValueKind::Int;
}

impl NwValueType for bool {
    const NW_VALUE_KIND: NwValueKind = NwValueKind::Int;
}

impl NwValueType for f32 {
    const NW_VALUE_KIND: NwValueKind = NwValueKind::Float;
}

impl NwValueType for u32 {
    const NW_VALUE_KIND: NwValueKind = NwValueKind::Object;
}

impl NwValueType for String {
    const NW_VALUE_KIND: NwValueKind = NwValueKind::String;
}

impl NwValueType for Vec<u8> {
    const NW_VALUE_KIND: NwValueKind = NwValueKind::String;
}

/// Runtime-neutral reader used by generated operation request decoders.
///
/// This API is hidden because it is an expansion contract, not a second
/// public NWScript runtime. Domain runtimes provide the concrete stack and
/// error type; declaration macros provide the field-order traversal.
#[doc(hidden)]
pub trait NwStackReader {
    type Error;

    fn read_int(&mut self, field: &'static str) -> Result<i32, Self::Error>;
    fn read_float(&mut self, field: &'static str) -> Result<f32, Self::Error>;
    fn read_string(&mut self, field: &'static str) -> Result<Vec<u8>, Self::Error>;
    fn read_object(&mut self, field: &'static str) -> Result<u32, Self::Error>;
    fn invalid_value(&self, field: &'static str, message: &str) -> Self::Error;
    fn finish(&mut self, declaration: &'static str) -> Result<(), Self::Error>;
}

/// Converts one declared field from a runtime stack.
#[doc(hidden)]
pub trait NwFromStack<R: NwStackReader>: Sized {
    fn read_from(reader: &mut R, field: &'static str) -> Result<Self, R::Error>;
}

/// Request decoder emitted by `#[nwnrs_operation]`.
#[doc(hidden)]
pub trait NwOperationRequest<R: NwStackReader>: Sized {
    fn decode_request(reader: &mut R) -> Result<Self, R::Error>;
}

/// Encoding policy selected by a typed operation declaration.
#[doc(hidden)]
pub trait NwResponsePolicy<T, W: NwStackWriter> {
    fn encode(response: T, writer: &mut W) -> Result<(), W::Error>;
}

/// Encode a successful response directly through its declared NWScript codec.
#[doc(hidden)]
pub struct NwDirectResponse;

impl<T, W> NwResponsePolicy<T, W> for NwDirectResponse
where
    T: NwToStack<W>,
    W: NwStackWriter,
{
    fn encode(response: T, writer: &mut W) -> Result<(), W::Error> {
        response.write_to(writer)
    }
}

/// Emit no return value. Used by void operations, including compatibility
/// no-ops for missing objects.
#[doc(hidden)]
pub struct NwNoOutput;

impl<T, W: NwStackWriter> NwResponsePolicy<T, W> for NwNoOutput {
    fn encode(_response: T, _writer: &mut W) -> Result<(), W::Error> {
        Ok(())
    }
}

/// Encode an optional value, using its type's default when it is absent.
#[doc(hidden)]
pub struct NwMissingDefault;

impl<T, W> NwResponsePolicy<Option<T>, W> for NwMissingDefault
where
    T: Default,
    T: NwToStack<W>,
    W: NwStackWriter,
{
    fn encode(response: Option<T>, writer: &mut W) -> Result<(), W::Error> {
        response.unwrap_or_default().write_to(writer)
    }
}

/// Encode an optional integer-domain value as `-1` when absent.
#[doc(hidden)]
pub struct NwMissingMinusOne;

impl<T, W> NwResponsePolicy<Option<T>, W> for NwMissingMinusOne
where
    T: NwToStack<W>,
    W: NwStackWriter,
{
    fn encode(response: Option<T>, writer: &mut W) -> Result<(), W::Error> {
        match response {
            Some(value) => value.write_to(writer),
            None => writer.write_int(-1),
        }
    }
}

/// Typed operation schema emitted by `#[nwnrs_operation]`.
#[doc(hidden)]
pub trait NwOperationDefinition: NwDeclarationSealed + Send + Sync + 'static {
    type Response: 'static;
    type ResponsePolicy;

    const DESCRIPTOR: &'static NwOperationDescriptor;
}

/// Runtime-neutral phase identity shared by generated event declarations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc(hidden)]
pub enum NwPhase {
    Before,
    After,
}

/// The closed set of outcomes supported by a generated event phase.
///
/// The kind is runtime-neutral. It describes which controls a phase accepts at
/// the NWScript boundary without coupling the declaration crate to a particular
/// server's event-frame implementation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[doc(hidden)]
pub enum NwEventOutcomeKind {
    /// The phase is observational and cannot alter the native operation.
    Observe,
    /// The phase may continue or cancel the native operation.
    ContinueOrCancel,
    /// The phase may accept or reject the native operation and provide a
    /// boundary result such as a rejection message.
    AcceptOrReject,
}

impl NwEventOutcomeKind {
    /// Checks whether `NWNRS_SkipEvent()` is valid for this phase.
    #[must_use]
    pub const fn accepts_skip(self) -> bool {
        matches!(self, Self::ContinueOrCancel | Self::AcceptOrReject)
    }

    /// Checks whether the phase accepts a string result through the NWScript
    /// boundary.
    #[must_use]
    pub const fn accepts_string_result(self) -> bool {
        matches!(self, Self::AcceptOrReject)
    }
}

/// A typed outcome marker emitted by `#[nwnrs_event]`.
///
/// The supertrait is implemented only by this crate's closed set of outcome
/// markers and the declaration macro's generated phase types. This keeps
/// event control semantics from being inferred from Rust type names.
#[doc(hidden)]
pub trait NwEventOutcome: NwDeclarationSealed + Clone + 'static {
    /// Semantic outcome kind for the marker.
    const KIND: NwEventOutcomeKind;
}

/// Marker outcome for an observational event phase.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[doc(hidden)]
pub struct NwObserve;

/// Typed outcome of a phase that may continue or cancel its native action.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[doc(hidden)]
pub enum NwContinueOrCancel {
    #[default]
    Continue,
    Cancel,
}

/// Typed outcome of a phase that may accept or reject its native action.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[doc(hidden)]
pub enum NwAcceptOrReject {
    #[default]
    Accept,
    Reject,
}

impl NwDeclarationSealed for NwObserve {}
impl NwDeclarationSealed for NwContinueOrCancel {}
impl NwDeclarationSealed for NwAcceptOrReject {}

impl NwEventOutcome for NwObserve {
    const KIND: NwEventOutcomeKind = NwEventOutcomeKind::Observe;
}

impl NwEventOutcome for NwContinueOrCancel {
    const KIND: NwEventOutcomeKind = NwEventOutcomeKind::ContinueOrCancel;
}

impl NwEventOutcome for NwAcceptOrReject {
    const KIND: NwEventOutcomeKind = NwEventOutcomeKind::AcceptOrReject;
}

/// Generated phase of a typed event declaration.
#[doc(hidden)]
pub trait NwEventPhase<E: NwEventDefinition>: NwDeclarationSealed + Clone + 'static {
    type Outcome: NwEventOutcome;

    const PHASE: NwPhase;
}

/// Typed event schema emitted by `#[nwnrs_event]`.
#[doc(hidden)]
pub trait NwEventDefinition: NwDeclarationSealed + Send + Sync + Sized + 'static {
    type Before: NwEventPhase<Self>;
    type After: NwEventPhase<Self>;

    const DESCRIPTOR: &'static NwEventDescriptor;
}

/// Hidden supertrait implemented only by declaration macro expansions.
#[doc(hidden)]
pub trait NwDeclarationSealed {}

/// Runtime-neutral writer used by generated event payload encoders.
#[doc(hidden)]
pub trait NwStackWriter {
    type Error;

    fn write_int(&mut self, value: i32) -> Result<(), Self::Error>;
    fn write_float(&mut self, value: f32) -> Result<(), Self::Error>;
    fn write_string(&mut self, value: &[u8]) -> Result<(), Self::Error>;
    fn write_object(&mut self, value: u32) -> Result<(), Self::Error>;
}

/// Converts one declared field to a runtime stack.
#[doc(hidden)]
pub trait NwToStack<W: NwStackWriter> {
    fn write_to(&self, writer: &mut W) -> Result<(), W::Error>;
}

/// Payload encoder emitted for every declared event phase.
#[doc(hidden)]
pub trait NwEventPayload<W: NwStackWriter> {
    fn encode_payload(&self, writer: &mut W) -> Result<(), W::Error>;
}

impl<R: NwStackReader> NwFromStack<R> for i32 {
    fn read_from(reader: &mut R, field: &'static str) -> Result<Self, R::Error> {
        reader.read_int(field)
    }
}

impl<R: NwStackReader> NwFromStack<R> for bool {
    fn read_from(reader: &mut R, field: &'static str) -> Result<Self, R::Error> {
        let value = reader.read_int(field)?;
        match value {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(reader.invalid_value(field, "expected 0 or 1")),
        }
    }
}

impl<R: NwStackReader> NwFromStack<R> for f32 {
    fn read_from(reader: &mut R, field: &'static str) -> Result<Self, R::Error> {
        reader.read_float(field)
    }
}

impl<R: NwStackReader> NwFromStack<R> for Vec<u8> {
    fn read_from(reader: &mut R, field: &'static str) -> Result<Self, R::Error> {
        reader.read_string(field)
    }
}

impl<R: NwStackReader> NwFromStack<R> for String {
    fn read_from(reader: &mut R, field: &'static str) -> Result<Self, R::Error> {
        let bytes = reader.read_string(field)?;
        String::from_utf8(bytes)
            .map_err(|_error| reader.invalid_value(field, "expected UTF-8 text"))
    }
}

impl<R: NwStackReader> NwFromStack<R> for u32 {
    fn read_from(reader: &mut R, field: &'static str) -> Result<Self, R::Error> {
        reader.read_object(field)
    }
}

impl<W: NwStackWriter> NwToStack<W> for i32 {
    fn write_to(&self, writer: &mut W) -> Result<(), W::Error> {
        writer.write_int(*self)
    }
}
impl<W: NwStackWriter> NwToStack<W> for bool {
    fn write_to(&self, writer: &mut W) -> Result<(), W::Error> {
        writer.write_int(i32::from(*self))
    }
}
impl<W: NwStackWriter> NwToStack<W> for f32 {
    fn write_to(&self, writer: &mut W) -> Result<(), W::Error> {
        writer.write_float(*self)
    }
}
impl<W: NwStackWriter> NwToStack<W> for Vec<u8> {
    fn write_to(&self, writer: &mut W) -> Result<(), W::Error> {
        writer.write_string(self)
    }
}
impl<W: NwStackWriter> NwToStack<W> for String {
    fn write_to(&self, writer: &mut W) -> Result<(), W::Error> {
        writer.write_string(self.as_bytes())
    }
}
impl<W: NwStackWriter> NwToStack<W> for u32 {
    fn write_to(&self, writer: &mut W) -> Result<(), W::Error> {
        writer.write_object(*self)
    }
}

/// Typed parameter or payload field in a family declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NwFieldDescriptor {
    /// Rust field identifier.
    pub rust_name:     &'static str,
    /// NWScript field or parameter identifier.
    pub nwscript_name: &'static str,
    /// Rust type spelling supplied by the declaration, retained for source
    /// diagnostics only.
    ///
    /// Generators must use [`Self::kind`] for behavior; matching this text is
    /// unsupported.
    pub rust_type:     &'static str,
    /// Semantic value kind used by renderers and boundary codecs.
    pub kind:          NwValueKind,
    /// Documentation collected from `///` attributes on the field.
    pub docs:          &'static str,
    /// Optional NWScript default expression, without a leading `=`.
    pub default:       Option<&'static str>,
}

/// Event phase and its payload fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NwEventPhaseDescriptor {
    /// Phase identifier, such as `Before` or `After`.
    pub name:         &'static str,
    /// Payload struct identifier.
    pub payload_name: &'static str,
    /// Documentation collected from `///` attributes on the payload struct.
    pub docs:         &'static str,
    /// Typed control/result semantics accepted by this phase.
    pub outcome:      NwEventOutcomeKind,
    /// Payload fields in declaration order.
    pub fields:       &'static [NwFieldDescriptor],
}

/// Typed event-family declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NwEventDescriptor {
    /// Rust module identifier containing the phase payloads.
    pub module: &'static str,
    /// Owning NWScript family identifier.
    pub family: &'static str,
    /// Event domain, such as `ability`.
    pub domain: &'static str,
    /// Event name within the domain, such as `change`.
    pub event:  &'static str,
    /// Documentation collected from `///` attributes on the module.
    pub docs:   &'static str,
    /// Optional declaration source information.
    pub source: Option<NwSourceMetadata>,
    /// Event phases in the order specified by `phases(...)`.
    pub phases: &'static [NwEventPhaseDescriptor],
}

impl NwEventDescriptor {
    /// Returns the canonical dotted event name.
    #[must_use]
    pub fn name(&self) -> String {
        format!("{}.{}", self.domain, self.event)
    }

    /// Returns the canonical flattened subject used by NWScript attributes
    /// and the runtime subscription boundary.
    ///
    /// The Rust module name is not used here: it is an implementation namespace
    /// for the payload structs, while the public event identity is defined
    /// solely by the typed `domain` and `event`.
    #[must_use]
    pub fn subject(&self) -> String {
        format!("{}_{}", self.domain, self.event)
    }

    /// Finds a phase by its declaration identifier.
    #[must_use]
    pub fn phase(&self, name: &str) -> Option<&NwEventPhaseDescriptor> {
        self.phases.iter().find(|phase| phase.name == name)
    }
}

/// Typed NWScript operation declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NwOperationDescriptor {
    /// Rust struct identifier representing the operation.
    pub rust_name:   &'static str,
    /// Owning NWScript family identifier.
    pub family:      &'static str,
    /// Semantic domain within the owning family.
    pub domain:      &'static str,
    /// Public NWScript function name.
    pub name:        &'static str,
    /// Runtime dispatch identity.
    pub dispatch:    &'static str,
    /// NWScript return type spelling as written by the declaration.
    pub return_type: &'static str,
    /// Semantic result kind used by renderers and boundary codecs.
    pub return_kind: NwValueKind,
    /// Documentation collected from `///` attributes on the struct.
    pub docs:        &'static str,
    /// Optional declaration source information.
    pub source:      Option<NwSourceMetadata>,
    /// Operation parameters in declaration order.
    pub fields:      &'static [NwFieldDescriptor],
}
