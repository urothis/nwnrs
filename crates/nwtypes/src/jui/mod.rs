#![forbid(unsafe_code)]
#![doc = include_str!("README.md")]

mod document;
mod semantic;

use std::{
    collections::HashSet,
    fmt,
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

pub use document::{
    JuiDocument, JuiDocumentContent, JuiDocumentMode, JuiRecoverySource, JuiSourceEdit,
    JuiSourceEditResult,
};
pub use semantic::{
    JuiCollectionProjection, JuiEdit, JuiEditKind, JuiEditResult, JuiHierarchyPage,
    JuiNodeProjection, JuiPageInfo, JuiPageRequest, JuiPrimitiveProjection, JuiSemanticDocument,
    JuiSemanticProperty, JuiSnapshot,
};
use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value, json};
use tracing::instrument;

use crate::{
    localization::StrRef,
    resman::{CachePolicy, Res, ResMan, ResManError, ResRefError, ResType, ResolvedResRef},
};

/// NWN resource type id for JSON UI resources.
pub const JUI_RES_TYPE: ResType = ResType(2083);

const DUPLICATE_KEY_MARKER: &str = "jui duplicate object key: ";
/// Errors while reading, parsing, or resolving a JUI resource.
#[derive(Debug)]
pub enum JuiError {
    /// An I/O operation failed.
    Io(io::Error),
    /// The input was not valid UTF-8.
    Utf8(std::str::Utf8Error),
    /// The input was not valid JSON.
    Json(serde_json::Error),
    /// A duplicate object key was found.
    DuplicateKey {
        /// JSON path of the object containing the duplicate key.
        path: String,
        /// The repeated key.
        key:  String,
    },
    /// Resource-manager access failed.
    ResMan(ResManError),
    /// A resource-reference could not be constructed.
    ResRef(ResRefError),
    /// A raw-tree mutation could not be completed.
    Mutation(JuiMutationError),
    /// Invalid or unsupported payload.
    Message(String),
}

impl JuiError {
    /// Creates a free-form JUI error message.
    #[must_use]
    pub fn msg(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }
}

impl fmt::Display for JuiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Utf8(error) => error.fmt(f),
            Self::Json(error) => error.fmt(f),
            Self::DuplicateKey {
                path,
                key,
            } => {
                write!(f, "duplicate JUI object key {key:?} at {path}")
            }
            Self::ResMan(error) => error.fmt(f),
            Self::ResRef(error) => error.fmt(f),
            Self::Mutation(error) => error.fmt(f),
            Self::Message(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for JuiError {}

impl From<io::Error> for JuiError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<std::str::Utf8Error> for JuiError {
    fn from(value: std::str::Utf8Error) -> Self {
        Self::Utf8(value)
    }
}

impl From<serde_json::Error> for JuiError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl From<ResManError> for JuiError {
    fn from(value: ResManError) -> Self {
        Self::ResMan(value)
    }
}

impl From<ResRefError> for JuiError {
    fn from(value: ResRefError) -> Self {
        Self::ResRef(value)
    }
}

impl From<JuiMutationError> for JuiError {
    fn from(value: JuiMutationError) -> Self {
        Self::Mutation(value)
    }
}

/// Result type for JUI operations.
pub type JuiResult<T> = Result<T, JuiError>;

/// A JSON path identifying an object member or array element in a JUI tree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct JuiPath {
    segments: Vec<JuiPathSegment>,
}

impl JuiPath {
    /// Returns the root path.
    #[must_use]
    pub fn root() -> Self {
        Self::default()
    }

    /// Returns this path with an object key appended.
    #[must_use]
    pub fn child_key(&self, key: impl Into<String>) -> Self {
        let mut path = self.clone();
        path.segments.push(JuiPathSegment::Key(key.into()));
        path
    }

    /// Returns this path with an array index appended.
    #[must_use]
    pub fn child_index(&self, index: usize) -> Self {
        let mut path = self.clone();
        path.segments.push(JuiPathSegment::Index(index));
        path
    }

    /// Returns the path segments.
    #[must_use]
    pub fn segments(&self) -> &[JuiPathSegment] {
        &self.segments
    }

    /// Returns this path in RFC 6901 JSON-pointer notation.
    #[must_use]
    pub fn to_json_pointer(&self) -> String {
        if self.segments.is_empty() {
            return String::new();
        }

        let mut pointer = String::new();
        for segment in &self.segments {
            pointer.push('/');
            match segment {
                JuiPathSegment::Key(key) => {
                    pointer.push_str(&key.replace('~', "~0").replace('/', "~1"));
                }
                JuiPathSegment::Index(index) => pointer.push_str(&index.to_string()),
            }
        }
        pointer
    }

    /// Parses an RFC 6901 JSON pointer. A numeric segment selects an array
    /// index or a decimal object key, depending on the value encountered
    /// during traversal.
    ///
    /// # Errors
    ///
    /// Returns [`JuiError::Mutation`] for a malformed pointer.
    pub fn from_json_pointer(pointer: &str) -> JuiResult<Self> {
        if pointer.is_empty() {
            return Ok(Self::root());
        }
        if !pointer.starts_with('/') {
            return Err(JuiMutationError::invalid_pointer(
                pointer,
                "JSON pointers must be empty or start with '/'",
            )
            .into());
        }

        let mut segments = Vec::new();
        for encoded in pointer.split('/').skip(1) {
            let mut decoded = String::new();
            let mut chars = encoded.chars();
            while let Some(character) = chars.next() {
                if character != '~' {
                    decoded.push(character);
                    continue;
                }
                match chars.next() {
                    Some('0') => decoded.push('~'),
                    Some('1') => decoded.push('/'),
                    Some(other) => {
                        return Err(JuiMutationError::invalid_pointer(
                            pointer,
                            format!("invalid escape '~{other}'"),
                        )
                        .into());
                    }
                    None => {
                        return Err(JuiMutationError::invalid_pointer(
                            pointer,
                            "trailing '~' escape",
                        )
                        .into());
                    }
                }
            }

            // Keep RFC 6901's canonical array-index spelling.  A numeric
            // object key such as `"01"` is still a perfectly valid object
            // member, but it is not a valid array index; preserving it as a
            // key prevents `/metadata/01` from being silently redirected to
            // `/metadata/1` during document-aware traversal.
            if is_canonical_array_index(&decoded) {
                if let Ok(index) = decoded.parse::<usize>() {
                    segments.push(JuiPathSegment::Index(index));
                } else {
                    // An arbitrarily large numeric object key remains
                    // addressable even on a platform whose `usize` cannot
                    // represent it as an array index.
                    segments.push(JuiPathSegment::Key(decoded));
                }
            } else {
                segments.push(JuiPathSegment::Key(decoded));
            }
        }
        Ok(Self {
            segments,
        })
    }

    /// Alias for [`JuiPath::from_json_pointer`].
    pub fn parse_json_pointer(pointer: &str) -> JuiResult<Self> {
        Self::from_json_pointer(pointer)
    }

    fn from_segments(segments: Vec<JuiPathSegment>) -> Self {
        Self {
            segments,
        }
    }

    fn is_prefix_of(&self, other: &Self) -> bool {
        other.segments.starts_with(&self.segments)
    }
}

impl fmt::Display for JuiPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pointer = self.to_json_pointer();
        if pointer.is_empty() {
            f.write_str("$")
        } else {
            f.write_str(&pointer)
        }
    }
}

/// Segment of a [`JuiPath`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum JuiPathSegment {
    /// An object property name.
    Key(String),
    /// An array element index.
    Index(usize),
}

/// Structured errors returned by raw JUI tree mutations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JuiMutationError {
    /// A JSON pointer could not be parsed.
    InvalidJsonPointer {
        /// The malformed pointer.
        pointer: String,
        /// Explanation of the malformed syntax.
        reason:  String,
    },
    /// A requested path does not exist.
    PathNotFound {
        /// Missing path.
        path: JuiPath,
    },
    /// A path expected an object but found another JSON value.
    ExpectedObject {
        /// Path whose value was not an object.
        path: JuiPath,
    },
    /// A path expected an array but found another JSON value.
    ExpectedArray {
        /// Path whose value was not an array.
        path: JuiPath,
    },
    /// An array index is outside the available range.
    IndexOutOfBounds {
        /// Array path.
        path:  JuiPath,
        /// Requested index.
        index: usize,
    },
    /// A child operation was given a path that is not `.../children/index`.
    InvalidChildPath {
        /// Invalid child path.
        path: JuiPath,
    },
    /// A child value must be a JSON object.
    ChildNotObject {
        /// Path associated with the child value.
        path: JuiPath,
    },
    /// Reparenting a node below itself would create an invalid hierarchy.
    ReparentCycle {
        /// Source child path.
        child:      JuiPath,
        /// Requested destination parent path.
        new_parent: JuiPath,
    },
}

impl JuiMutationError {
    fn invalid_pointer(pointer: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::InvalidJsonPointer {
            pointer: pointer.into(),
            reason:  reason.into(),
        }
    }
}

impl fmt::Display for JuiMutationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJsonPointer {
                pointer,
                reason,
            } => {
                write!(f, "invalid JSON pointer {pointer:?}: {reason}")
            }
            Self::PathNotFound {
                path,
            } => write!(f, "JUI path {path} was not found"),
            Self::ExpectedObject {
                path,
            } => write!(f, "JUI path {path} is not an object"),
            Self::ExpectedArray {
                path,
            } => write!(f, "JUI path {path} is not an array"),
            Self::IndexOutOfBounds {
                path,
                index,
            } => {
                write!(f, "JUI array path {path} has no index {index}")
            }
            Self::InvalidChildPath {
                path,
            } => {
                write!(f, "JUI child path {path} is not an element child path")
            }
            Self::ChildNotObject {
                path,
            } => {
                write!(f, "JUI child at {path} must be an object")
            }
            Self::ReparentCycle {
                child,
                new_parent,
            } => write!(
                f,
                "cannot reparent JUI child {child} below itself at {new_parent}"
            ),
        }
    }
}

impl std::error::Error for JuiMutationError {}

/// A parsed JUI resource with raw JSON as its authoritative representation.
#[derive(Debug, Clone)]
pub struct JuiFile {
    value:          Value,
    original_bytes: Option<Vec<u8>>,
    dirty:          bool,
}

impl JuiFile {
    /// Creates a neutral, immediately usable NUI window.
    ///
    /// The format crate owns these structural defaults so editor frontends do
    /// not need to construct raw JUI trees.
    #[must_use]
    pub fn new_window() -> Self {
        Self::from_value(json!({
            "accepts_input": true,
            "border": true,
            "closable": true,
            "collapsed": false,
            "edge_constraint": null,
            "font": "",
            "geometry": { "h": 240.0, "w": 400.0, "x": -1.0, "y": -1.0 },
            "resizable": true,
            "root": {
                "children": [
                    { "label": null, "type": "spacer", "value": null },
                    {
                        "children": [
                            { "label": null, "type": "spacer", "value": null },
                            {
                                "border": true,
                                "children": [{
                                    "children": [
                                        { "label": null, "type": "spacer", "value": null },
                                        {
                                            "children": [
                                                { "label": null, "type": "spacer", "value": null },
                                                {
                                                    "height": 36.0,
                                                    "id": "welcome_label",
                                                    "label": null,
                                                    "text_halign": 0,
                                                    "text_valign": 0,
                                                    "type": "label",
                                                    "value": "Hello from JUI",
                                                    "width": 220.0
                                                },
                                                { "label": null, "type": "spacer", "value": null }
                                            ],
                                            "height": 36.0,
                                            "label": null,
                                            "type": "row",
                                            "value": null
                                        },
                                        { "label": null, "type": "spacer", "value": null }
                                    ],
                                    "height": 120.0,
                                    "label": null,
                                    "type": "col",
                                    "value": null,
                                    "width": 300.0
                                }],
                                "height": 120.0,
                                "label": null,
                                "scrollbars": 0,
                                "type": "group",
                                "value": null,
                                "width": 300.0
                            },
                            { "label": null, "type": "spacer", "value": null }
                        ],
                        "height": 120.0,
                        "label": null,
                        "type": "row",
                        "value": null
                    },
                    { "label": null, "type": "spacer", "value": null }
                ],
                "label": null,
                "type": "col",
                "value": null
            },
            "size_constraint": null,
            "title": "New NUI Window",
            "transparent": false,
            "version": 1
        }))
    }

    /// Parses a JUI document from UTF-8 JSON bytes.
    ///
    /// The original bytes are retained and are returned byte-for-byte by
    /// [`write_jui`] until the document is mutated. Duplicate object keys are
    /// rejected because they cannot be preserved by `serde_json::Value`.
    ///
    /// # Errors
    ///
    /// Returns [`JuiError`] when the bytes are not UTF-8 or valid JSON.
    pub fn parse(bytes: &[u8]) -> JuiResult<Self> {
        let _ = std::str::from_utf8(bytes)?;
        let json_bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        let mut deserializer = serde_json::Deserializer::from_slice(json_bytes);
        let value = UniqueValueSeed {
            path: JuiPath::root(),
        }
        .deserialize(&mut deserializer)
        .map_err(map_json_parse_error)?;
        deserializer.end().map_err(JuiError::Json)?;

        Ok(Self {
            value,
            original_bytes: Some(bytes.to_vec()),
            dirty: false,
        })
    }

    /// Creates a JUI document from a JSON value.
    ///
    /// Values created this way are considered authored content and therefore
    /// serialize immediately in deterministic pretty-printed form.
    #[must_use]
    pub fn from_value(value: Value) -> Self {
        Self {
            value,
            original_bytes: None,
            dirty: true,
        }
    }

    /// Returns the authoritative raw JSON value.
    #[must_use]
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// Returns the authoritative raw JSON value.
    #[must_use]
    pub fn raw(&self) -> &Value {
        &self.value
    }

    /// Marks the document dirty and returns a mutable reference to its JSON
    /// value.
    pub fn value_mut(&mut self) -> &mut Value {
        self.dirty = true;
        &mut self.value
    }

    /// Replaces the authoritative raw JSON value and marks the document dirty.
    pub fn replace_value(&mut self, value: Value) {
        self.value = value;
        self.dirty = true;
    }

    /// Sets an object property at `object_path` while preserving every other
    /// raw property.
    pub fn set_property(
        &mut self,
        object_path: &JuiPath,
        key: impl Into<String>,
        value: Value,
    ) -> JuiResult<Option<Value>> {
        let object = value_at_mut(&mut self.value, object_path)?
            .as_object_mut()
            .ok_or_else(|| JuiMutationError::ExpectedObject {
                path: object_path.clone(),
            })?;
        self.dirty = true;
        Ok(object.insert(key.into(), value))
    }

    /// Sets an object property at an RFC 6901 JSON pointer.
    pub fn set_property_at(
        &mut self,
        object_pointer: &str,
        key: impl Into<String>,
        value: Value,
    ) -> JuiResult<Option<Value>> {
        let path = JuiPath::from_json_pointer(object_pointer)?;
        self.set_property(&path, key, value)
    }

    /// Alias for [`JuiFile::set_property`].
    pub fn set_object_property(
        &mut self,
        object_path: &JuiPath,
        key: impl Into<String>,
        value: Value,
    ) -> JuiResult<Option<Value>> {
        self.set_property(object_path, key, value)
    }

    /// Sets an object property at an RFC 6901 pointer.
    pub fn set_object_property_at(
        &mut self,
        object_pointer: &str,
        key: impl Into<String>,
        value: Value,
    ) -> JuiResult<Option<Value>> {
        self.set_property_at(object_pointer, key, value)
    }

    /// Removes an object property at `object_path`.
    pub fn remove_property(&mut self, object_path: &JuiPath, key: &str) -> JuiResult<Value> {
        let object = value_at_mut(&mut self.value, object_path)?
            .as_object_mut()
            .ok_or_else(|| JuiMutationError::ExpectedObject {
                path: object_path.clone(),
            })?;
        let Some(value) = object.remove(key) else {
            return Err(JuiMutationError::PathNotFound {
                path: object_path.child_key(key),
            }
            .into());
        };
        self.dirty = true;
        Ok(value)
    }

    /// Removes an object property at an RFC 6901 JSON pointer.
    pub fn remove_property_at(&mut self, object_pointer: &str, key: &str) -> JuiResult<Value> {
        let path = JuiPath::from_json_pointer(object_pointer)?;
        self.remove_property(&path, key)
    }

    /// Alias for [`JuiFile::remove_property`].
    pub fn remove_object_property(&mut self, object_path: &JuiPath, key: &str) -> JuiResult<Value> {
        self.remove_property(object_path, key)
    }

    /// Removes an object property at an RFC 6901 pointer.
    pub fn remove_object_property_at(
        &mut self,
        object_pointer: &str,
        key: &str,
    ) -> JuiResult<Value> {
        self.remove_property_at(object_pointer, key)
    }

    /// Replaces a value at a [`JuiPath`].
    pub fn set_value(&mut self, path: &JuiPath, value: Value) -> JuiResult<Value> {
        self.set_value_at_path(path, value)
    }

    /// Replaces a value at an existing path, including the document root.
    pub fn set_value_at_path(&mut self, path: &JuiPath, value: Value) -> JuiResult<Value> {
        if path.segments.is_empty() {
            let previous = std::mem::replace(&mut self.value, value);
            self.dirty = true;
            return Ok(previous);
        }
        let (parent_path, segment) = split_last_path(path)?;
        let parent = value_at_mut(&mut self.value, &parent_path)?;
        let previous = match segment {
            JuiPathSegment::Key(key) => parent
                .as_object_mut()
                .ok_or_else(|| JuiMutationError::ExpectedObject {
                    path: parent_path.clone(),
                })?
                .get_mut(&key)
                .ok_or_else(|| JuiMutationError::PathNotFound {
                    path: path.clone()
                })
                .map(|slot| std::mem::replace(slot, value))?,
            JuiPathSegment::Index(index) => match parent {
                Value::Array(array) => array
                    .get_mut(index)
                    .ok_or_else(|| JuiMutationError::IndexOutOfBounds {
                        path: parent_path.clone(),
                        index,
                    })
                    .map(|slot| std::mem::replace(slot, value))?,
                Value::Object(object) => object
                    .get_mut(&index.to_string())
                    .ok_or_else(|| JuiMutationError::PathNotFound {
                        path: path.clone()
                    })
                    .map(|slot| std::mem::replace(slot, value))?,
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                    return Err(JuiMutationError::ExpectedArray {
                        path: parent_path.clone(),
                    }
                    .into());
                }
            },
        };
        self.dirty = true;
        Ok(previous)
    }

    /// Replaces a value at an RFC 6901 JSON pointer.
    pub fn set_value_at(&mut self, pointer: &str, value: Value) -> JuiResult<Value> {
        let path = JuiPath::from_json_pointer(pointer)?;
        self.set_value_at_path(&path, value)
    }

    /// Removes a value at an object or array path.
    pub fn remove_value_at_path(&mut self, path: &JuiPath) -> JuiResult<Value> {
        if path.segments.is_empty() {
            return Err(JuiMutationError::InvalidChildPath {
                path: path.clone()
            }
            .into());
        }
        let (parent_path, segment) = split_last_path(path)?;
        let parent = value_at_mut(&mut self.value, &parent_path)?;
        let value = match segment {
            JuiPathSegment::Key(key) => parent
                .as_object_mut()
                .ok_or_else(|| JuiMutationError::ExpectedObject {
                    path: parent_path.clone(),
                })?
                .remove(&key)
                .ok_or_else(|| JuiMutationError::PathNotFound {
                    path: path.clone()
                })?,
            JuiPathSegment::Index(index) => {
                if let Some(array) = parent.as_array_mut() {
                    if index >= array.len() {
                        return Err(JuiMutationError::IndexOutOfBounds {
                            path: parent_path,
                            index,
                        }
                        .into());
                    }
                    array.remove(index)
                } else if let Some(object) = parent.as_object_mut() {
                    object.remove(&index.to_string()).ok_or_else(|| {
                        JuiMutationError::PathNotFound {
                            path: path.clone()
                        }
                    })?
                } else {
                    return Err(JuiMutationError::ExpectedArray {
                        path: parent_path
                    }
                    .into());
                }
            }
        };
        self.dirty = true;
        Ok(value)
    }

    /// Removes a value at an RFC 6901 JSON pointer.
    pub fn remove_value_at(&mut self, pointer: &str) -> JuiResult<Value> {
        let path = JuiPath::from_json_pointer(pointer)?;
        self.remove_value_at_path(&path)
    }

    /// Removes a value at a [`JuiPath`].
    pub fn remove_value(&mut self, path: &JuiPath) -> JuiResult<Value> {
        self.remove_value_at_path(path)
    }

    /// Inserts an object child into a parent's `children` array.
    pub fn insert_child(
        &mut self,
        parent_path: &JuiPath,
        index: usize,
        child: Value,
    ) -> JuiResult<()> {
        if !child.is_object() {
            return Err(JuiMutationError::ChildNotObject {
                path: parent_path.child_key("children").child_index(index),
            }
            .into());
        }
        let parent = value_at_mut(&mut self.value, parent_path)?
            .as_object_mut()
            .ok_or_else(|| JuiMutationError::ExpectedObject {
                path: parent_path.clone(),
            })?;
        let children = parent
            .entry("children".to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| JuiMutationError::ExpectedArray {
                path: parent_path.child_key("children"),
            })?;
        if index > children.len() {
            return Err(JuiMutationError::IndexOutOfBounds {
                path: parent_path.child_key("children"),
                index,
            }
            .into());
        }
        children.insert(index, child);
        self.dirty = true;
        Ok(())
    }

    /// Inserts an object child using an RFC 6901 parent pointer.
    pub fn insert_child_at(
        &mut self,
        parent_pointer: &str,
        index: usize,
        child: Value,
    ) -> JuiResult<()> {
        let path = JuiPath::from_json_pointer(parent_pointer)?;
        self.insert_child(&path, index, child)
    }

    /// Removes and returns an object child addressed as `.../children/index`.
    pub fn remove_child(&mut self, child_path: &JuiPath) -> JuiResult<Value> {
        let (parent_path, index) = child_parent_and_index(child_path)?;
        let parent = value_at_mut(&mut self.value, &parent_path)?
            .as_object_mut()
            .ok_or_else(|| JuiMutationError::ExpectedObject {
                path: parent_path.clone(),
            })?;
        let children_path = parent_path.child_key("children");
        let children = parent
            .get_mut("children")
            .ok_or_else(|| JuiMutationError::PathNotFound {
                path: children_path.clone(),
            })?
            .as_array_mut()
            .ok_or_else(|| JuiMutationError::ExpectedArray {
                path: children_path.clone(),
            })?;
        if index >= children.len() {
            return Err(JuiMutationError::IndexOutOfBounds {
                path: children_path,
                index,
            }
            .into());
        }
        let value = children.remove(index);
        self.dirty = true;
        Ok(value)
    }

    /// Removes and returns a child addressed by an RFC 6901 pointer.
    pub fn remove_child_at(&mut self, child_pointer: &str) -> JuiResult<Value> {
        let path = JuiPath::from_json_pointer(child_pointer)?;
        self.remove_child(&path)
    }

    /// Moves one child within its current parent.
    pub fn reorder_child(&mut self, child_path: &JuiPath, new_index: usize) -> JuiResult<()> {
        let (parent_path, old_index) = child_parent_and_index(child_path)?;
        let parent = value_at_mut(&mut self.value, &parent_path)?
            .as_object_mut()
            .ok_or_else(|| JuiMutationError::ExpectedObject {
                path: parent_path.clone(),
            })?;
        let children_path = parent_path.child_key("children");
        let children = parent
            .get_mut("children")
            .ok_or_else(|| JuiMutationError::PathNotFound {
                path: children_path.clone(),
            })?
            .as_array_mut()
            .ok_or_else(|| JuiMutationError::ExpectedArray {
                path: children_path.clone(),
            })?;
        if old_index >= children.len() || new_index >= children.len() {
            return Err(JuiMutationError::IndexOutOfBounds {
                path:  children_path,
                index: new_index,
            }
            .into());
        }
        if old_index != new_index {
            let child = children.remove(old_index);
            children.insert(new_index, child);
            self.dirty = true;
        }
        Ok(())
    }

    /// Moves one child within its current parent using an RFC 6901 pointer.
    pub fn reorder_child_at(&mut self, child_pointer: &str, new_index: usize) -> JuiResult<()> {
        let path = JuiPath::from_json_pointer(child_pointer)?;
        self.reorder_child(&path, new_index)
    }

    /// Alias for [`JuiFile::reorder_child`].
    pub fn move_child(&mut self, child_path: &JuiPath, new_index: usize) -> JuiResult<()> {
        self.reorder_child(child_path, new_index)
    }

    /// Alias for [`JuiFile::reorder_child_at`].
    pub fn move_child_at(&mut self, child_pointer: &str, new_index: usize) -> JuiResult<()> {
        self.reorder_child_at(child_pointer, new_index)
    }

    /// Reparents a child into another element's `children` array without
    /// normalizing or reconstructing the surrounding raw tree.
    pub fn reparent_child(
        &mut self,
        child_path: &JuiPath,
        new_parent_path: &JuiPath,
        new_index: usize,
    ) -> JuiResult<()> {
        let (source_parent, source_index) = child_parent_and_index(child_path)?;
        if child_path.is_prefix_of(new_parent_path) {
            return Err(JuiMutationError::ReparentCycle {
                child:      child_path.clone(),
                new_parent: new_parent_path.clone(),
            }
            .into());
        }
        if source_parent == *new_parent_path {
            return self.reorder_child(child_path, new_index);
        }

        validate_insert_target(&self.value, new_parent_path, new_index)?;
        let mut adjusted_parent = new_parent_path.clone();
        adjust_path_after_removal(&mut adjusted_parent, &source_parent, source_index);

        let child = self.remove_child(child_path)?;
        // The destination was validated before removal. A failure here means
        // the raw tree changed unexpectedly between those two operations.
        self.insert_child(&adjusted_parent, new_index, child)?;
        Ok(())
    }

    /// Reparents a child using RFC 6901 pointers.
    pub fn reparent_child_at(
        &mut self,
        child_pointer: &str,
        new_parent_pointer: &str,
        new_index: usize,
    ) -> JuiResult<()> {
        let child_path = JuiPath::from_json_pointer(child_pointer)?;
        let parent_path = JuiPath::from_json_pointer(new_parent_pointer)?;
        self.reparent_child(&child_path, &parent_path, new_index)
    }

    /// Checks whether the document has been changed since parsing.
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Returns the original bytes, when the document was parsed from bytes.
    #[must_use]
    pub fn original_bytes(&self) -> Option<&[u8]> {
        self.original_bytes.as_deref()
    }

    /// Returns a semantic window view when the root JSON value is an object.
    #[must_use]
    pub fn window(&self) -> Option<JuiWindow<'_>> {
        JuiWindow::new(&self.value)
    }

    /// Returns all `root`-descended semantic elements in depth-first
    /// document order.
    ///
    /// In addition to ordinary `children`, this includes elements embedded
    /// in list `row_template` tuples and structurally valid external
    /// `swap_views` arrays. Their exact JSON paths and contexts are available
    /// through [`JuiElement::path`] and [`JuiElement::context`].
    #[must_use]
    pub fn elements(&self) -> Vec<JuiElement<'_>> {
        let mut elements = Vec::new();
        let Some(root) = self.value.as_object().and_then(|object| object.get("root")) else {
            return elements;
        };
        collect_elements(
            root,
            JuiPath::root().child_key("root"),
            JuiElementContext::Root,
            false,
            &mut elements,
        );
        elements
    }

    /// Returns only the elements embedded in list templates or external swap
    /// extension contexts.
    #[must_use]
    pub fn embedded_elements(&self) -> Vec<JuiElement<'_>> {
        self.elements()
            .into_iter()
            .filter(JuiElement::is_embedded)
            .collect()
    }

    /// Discovers static and bind-backed image and font references.
    #[must_use]
    pub fn resource_references(&self) -> Vec<JuiResourceReference> {
        let mut references = Vec::new();
        let Some(object) = self.value.as_object() else {
            return references;
        };

        if let Some(value) = object.get("font")
            && let Some(reference) = resource_reference_from_value(
                JuiPath::root().child_key("font"),
                "font",
                JuiResourceKind::Font,
                value,
            )
        {
            references.push(reference);
        }

        if let Some(root) = object.get("root") {
            collect_resource_references(root, JuiPath::root().child_key("root"), &mut references);
        }
        collect_strref_references(&self.value, JuiPath::root(), None, &mut references);
        references
    }

    /// Resolves static resource references through an existing resource
    /// manager. Dynamic bind-backed references are returned unresolved.
    #[must_use]
    pub fn resolve_resources(&self, resman: &mut ResMan) -> Vec<JuiResolvedResource> {
        self.resource_references()
            .into_iter()
            .map(|reference| {
                let resolved = reference.name.as_deref().and_then(|name| {
                    reference.candidate_types.iter().find_map(|res_type| {
                        resolved_jui_reference(name, *res_type)
                            .filter(|resolved| resman.get_resolved(resolved).is_some())
                    })
                });
                JuiResolvedResource {
                    reference,
                    resolved,
                }
            })
            .collect()
    }

    /// Validates the document and returns non-panicking diagnostics.
    #[must_use]
    pub fn validate(&self, options: &JuiValidationOptions) -> Vec<JuiDiagnostic> {
        validate_value(&self.value, options)
    }

    /// Serializes the current value as deterministic pretty JSON with a final
    /// newline, regardless of source provenance.
    pub fn to_json_bytes(&self) -> JuiResult<Vec<u8>> {
        let mut bytes = serde_json::to_vec_pretty(&self.value)?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// Reads a JUI resource from disk.
    ///
    /// # Errors
    ///
    /// Returns [`JuiError`] if the file cannot be read or parsed.
    pub fn from_file(path: impl AsRef<Path>) -> JuiResult<Self> {
        let mut file = File::open(path.as_ref())?;
        read_jui(&mut file)
    }

    /// Reads a JUI resource from a resource-manager entry.
    ///
    /// # Errors
    ///
    /// Returns [`JuiError`] if the entry has another resource type or its
    /// payload cannot be read or parsed.
    pub fn from_res(res: &Res, cache_policy: CachePolicy) -> JuiResult<Self> {
        if res.resref().res_type() != JUI_RES_TYPE {
            return Err(JuiError::msg(format!(
                "expected jui resource, got {}",
                res.resref()
            )));
        }
        let bytes = res.read_all(cache_policy)?;
        Self::parse(&bytes)
    }

    /// Reads a JUI resource by name through a resource manager.
    ///
    /// # Errors
    ///
    /// Returns [`JuiError`] if the name is invalid, the resource is absent, or
    /// its payload cannot be parsed.
    pub fn from_resman(
        resman: &mut ResMan,
        name: &str,
        cache_policy: CachePolicy,
    ) -> JuiResult<Self> {
        let resolved = ResolvedResRef::new(name.to_string(), JUI_RES_TYPE)
            .map_err(|error| JuiError::msg(format!("invalid jui resref {name}: {error}")))?;
        let res = resman
            .get_resolved(&resolved)
            .ok_or_else(|| JuiError::msg(format!("jui not found in ResMan: {resolved}")))?;
        Self::from_res(&res, cache_policy)
    }

    /// Reads an optional JUI resource by name through a resource manager.
    ///
    /// `None` means that no resource with the requested name was available;
    /// malformed or incorrectly typed resources still return an error.
    ///
    /// # Errors
    ///
    /// Returns [`JuiError`] if the name is invalid or the resource payload
    /// cannot be parsed.
    pub fn optional_from_resman(
        resman: &mut ResMan,
        name: &str,
        cache_policy: CachePolicy,
    ) -> JuiResult<Option<Self>> {
        let resolved = ResolvedResRef::new(name.to_string(), JUI_RES_TYPE)
            .map_err(|error| JuiError::msg(format!("invalid jui resref {name}: {error}")))?;
        let Some(res) = resman.get_resolved(&resolved) else {
            return Ok(None);
        };
        Self::from_res(&res, cache_policy).map(Some)
    }
}

/// Reads a JUI document from any byte reader.
///
/// # Errors
///
/// Returns [`JuiError`] when reading or parsing fails.
#[instrument(level = "debug", skip_all, err)]
pub fn read_jui(reader: &mut dyn Read) -> JuiResult<JuiFile> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    JuiFile::parse(&bytes)
}

/// Parses a JUI document from a UTF-8 string.
///
/// # Errors
///
/// Returns [`JuiError`] when parsing fails.
pub fn parse_jui(text: &str) -> JuiResult<JuiFile> {
    JuiFile::parse(text.as_bytes())
}

/// Parses a JUI document from JSON bytes.
///
/// # Errors
///
/// Returns [`JuiError`] when parsing fails.
pub fn parse_jui_bytes(bytes: &[u8]) -> JuiResult<JuiFile> {
    JuiFile::parse(bytes)
}

/// Writes a JUI document to any byte writer.
///
/// An untouched parsed document is written from its retained source bytes.
/// Dirty or value-created documents are written as deterministic pretty JSON.
///
/// # Errors
///
/// Returns [`JuiError`] when serialization or writing fails.
pub fn write_jui(writer: &mut dyn Write, file: &JuiFile) -> JuiResult<()> {
    if !file.dirty
        && let Some(bytes) = file.original_bytes.as_deref()
    {
        writer.write_all(bytes)?;
        return Ok(());
    }
    writer.write_all(&file.to_json_bytes()?)?;
    Ok(())
}

/// Recognized or unknown NUI element kind.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum JuiElementKind {
    /// Horizontal row layout.
    Row,
    /// Vertical column layout.
    Col,
    /// Group/container layout.
    Group,
    /// Flexible spacer.
    Spacer,
    /// Text label.
    Label,
    /// Scrollable or multiline text.
    Text,
    /// Ordinary button.
    Button,
    /// Image-backed button.
    ButtonImage,
    /// Selectable image/button control.
    ButtonSelect,
    /// Boolean check control.
    Check,
    /// Image control.
    Image,
    /// Combo box control.
    Combo,
    /// Floating-point slider.
    SliderF,
    /// Integer slider.
    Slider,
    /// Progress control.
    Progress,
    /// Text-entry control.
    TextEdit,
    /// List control.
    List,
    /// Color picker control.
    ColorPicker,
    /// Option control.
    Options,
    /// Tab bar control.
    TabBar,
    /// Chart control.
    Chart,
    /// A kind not known by this crate's current vocabulary.
    Unknown(String),
}

/// The structural context in which an element occurs.
///
/// `children` is the only element hierarchy emitted by the NWN client itself.
/// List row-template elements and the `swap_views` shape used by a number of
/// current projects are represented separately so callers can edit them
/// without pretending that either extension is an ordinary child list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JuiElementContext {
    /// The document's `root` element.
    Root,
    /// A regular entry in an element's `children` array.
    Child,
    /// The element in the first slot of a `row_template` tuple.
    ListRowTemplate,
    /// An element in an external `swap_views` extension array.
    ExternalSwapView,
}

impl JuiElementContext {
    /// Returns a stable JSON-friendly context name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Child => "child",
            Self::ListRowTemplate => "list-row-template",
            Self::ExternalSwapView => "external-swap-view",
        }
    }

    /// Checks whether the element is embedded in a non-`children` value.
    #[must_use]
    pub const fn is_embedded(self) -> bool {
        matches!(self, Self::ListRowTemplate | Self::ExternalSwapView)
    }

    /// Checks whether the context is the recognized project-level swap
    /// extension rather than part of the current engine element vocabulary.
    #[must_use]
    pub const fn is_external_extension(self) -> bool {
        matches!(self, Self::ExternalSwapView)
    }
}

impl fmt::Display for JuiElementContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl JuiElementKind {
    /// Converts a wire-format type name into a semantic kind.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        match name {
            "row" => Self::Row,
            "col" => Self::Col,
            "group" => Self::Group,
            "spacer" => Self::Spacer,
            "label" => Self::Label,
            "text" => Self::Text,
            "button" => Self::Button,
            "button_image" => Self::ButtonImage,
            "button_select" => Self::ButtonSelect,
            "check" => Self::Check,
            "image" => Self::Image,
            "combo" => Self::Combo,
            "sliderf" => Self::SliderF,
            "slider" => Self::Slider,
            "progress" => Self::Progress,
            "textedit" => Self::TextEdit,
            "list" => Self::List,
            "color_picker" => Self::ColorPicker,
            "options" => Self::Options,
            "tabbar" => Self::TabBar,
            "chart" => Self::Chart,
            other => Self::Unknown(other.to_string()),
        }
    }

    /// Returns the wire-format kind name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Row => "row",
            Self::Col => "col",
            Self::Group => "group",
            Self::Spacer => "spacer",
            Self::Label => "label",
            Self::Text => "text",
            Self::Button => "button",
            Self::ButtonImage => "button_image",
            Self::ButtonSelect => "button_select",
            Self::Check => "check",
            Self::Image => "image",
            Self::Combo => "combo",
            Self::SliderF => "sliderf",
            Self::Slider => "slider",
            Self::Progress => "progress",
            Self::TextEdit => "textedit",
            Self::List => "list",
            Self::ColorPicker => "color_picker",
            Self::Options => "options",
            Self::TabBar => "tabbar",
            Self::Chart => "chart",
            Self::Unknown(name) => name,
        }
    }

    /// Checks whether the kind is part of the currently recognized vocabulary.
    #[must_use]
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }

    /// Checks whether the kind is a layout/container kind.
    #[must_use]
    pub fn is_layout(&self) -> bool {
        matches!(self, Self::Row | Self::Col | Self::Group | Self::Spacer)
    }
}

impl fmt::Display for JuiElementKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A borrowed semantic view of one NUI element object.
#[derive(Debug, Clone)]
pub struct JuiElement<'a> {
    path:     JuiPath,
    value:    &'a Value,
    object:   &'a Map<String, Value>,
    context:  JuiElementContext,
    embedded: bool,
}

/// List `row_template` entry.
///
/// Current engine output uses a three-item tuple of element, width, and
/// variable-width flag. A few tools emit the element object directly, so the
/// raw entry and `is_tuple` flag are retained rather than normalizing that
/// shape on read.
#[derive(Debug, Clone)]
pub struct JuiListTemplateCell<'a> {
    path:     JuiPath,
    value:    &'a Value,
    element:  Option<JuiElement<'a>>,
    width:    Option<f64>,
    variable: Option<bool>,
    tuple:    bool,
}

/// Canonical semantic name for a list row-template cell.
pub type NuiListTemplateCell<'a> = JuiListTemplateCell<'a>;

impl<'a> JuiListTemplateCell<'a> {
    /// Returns the JSON path to the tuple/object entry itself.
    #[must_use]
    pub fn path(&self) -> &JuiPath {
        &self.path
    }

    /// Returns the exact raw tuple/object entry.
    #[must_use]
    pub fn raw(&self) -> &'a Value {
        self.value
    }

    /// Returns the embedded element in tuple slot zero or the direct object.
    #[must_use]
    pub fn element(&self) -> Option<&JuiElement<'a>> {
        self.element.as_ref()
    }

    /// Returns the authored width hint for a tuple cell.
    #[must_use]
    pub const fn width(&self) -> Option<f64> {
        self.width
    }

    /// Checks whether the cell may grow to consume variable width.
    #[must_use]
    pub const fn variable(&self) -> Option<bool> {
        self.variable
    }

    /// Checks whether this entry used the current tuple representation.
    #[must_use]
    pub const fn is_tuple(&self) -> bool {
        self.tuple
    }
}

impl<'a> JuiElement<'a> {
    fn new_with_context(
        path: JuiPath,
        value: &'a Value,
        context: JuiElementContext,
        embedded: bool,
    ) -> Option<Self> {
        let object = value.as_object()?;
        Self {
            path,
            value,
            object,
            context,
            embedded,
        }
        .into()
    }

    /// Returns the element's JSON path.
    #[must_use]
    pub fn path(&self) -> &JuiPath {
        &self.path
    }

    /// Returns the raw object map.
    #[must_use]
    pub fn properties(&self) -> &'a Map<String, Value> {
        self.object
    }

    /// Returns the raw JSON value for this element.
    #[must_use]
    pub fn raw(&self) -> &'a Value {
        self.value
    }

    /// Returns the structural context for this element.
    #[must_use]
    pub const fn context(&self) -> JuiElementContext {
        self.context
    }

    /// Checks whether this element is embedded in a list template or an
    /// external swap-view extension.
    #[must_use]
    pub const fn is_embedded(&self) -> bool {
        self.embedded
    }

    /// Checks whether this element belongs to the recognized external swap
    /// extension shape.
    #[must_use]
    pub const fn is_external_extension(&self) -> bool {
        self.context.is_external_extension()
    }

    /// Returns a raw property by wire-format key.
    #[must_use]
    pub fn property(&self, key: &str) -> Option<&'a Value> {
        self.object.get(key)
    }

    /// Returns the element's raw type name, when present and textual.
    #[must_use]
    pub fn type_name(&self) -> Option<&'a str> {
        self.object.get("type").and_then(Value::as_str)
    }

    /// Returns the element's recognized or unknown semantic kind.
    #[must_use]
    pub fn kind(&self) -> JuiElementKind {
        self.type_name()
            .map(JuiElementKind::from_name)
            .unwrap_or_else(|| JuiElementKind::Unknown(String::new()))
    }

    /// Returns this element as a layout view when its kind is a layout.
    #[must_use]
    pub fn as_layout(&self) -> Option<NuiLayout<'a>> {
        self.kind().is_layout().then(|| self.clone())
    }

    /// Returns this element as a widget view when its kind is not a layout.
    #[must_use]
    pub fn as_widget(&self) -> Option<NuiWidget<'a>> {
        (!self.kind().is_layout()).then(|| self.clone())
    }

    /// Returns this element as a list view when its kind is `list`.
    #[must_use]
    pub fn as_list(&self) -> Option<NuiList<'a>> {
        matches!(self.kind(), JuiElementKind::List).then(|| self.clone())
    }

    /// Returns this element as a combo view when its kind is `combo`.
    #[must_use]
    pub fn as_combo(&self) -> Option<NuiCombo<'a>> {
        matches!(self.kind(), JuiElementKind::Combo).then(|| self.clone())
    }

    /// Returns this element as a tab-bar view when its kind is `tabbar`.
    #[must_use]
    pub fn as_tabbar(&self) -> Option<NuiTabBar<'a>> {
        matches!(self.kind(), JuiElementKind::TabBar).then(|| self.clone())
    }

    /// Returns this element as a chart view when its kind is `chart`.
    #[must_use]
    pub fn as_chart(&self) -> Option<NuiChart<'a>> {
        matches!(self.kind(), JuiElementKind::Chart).then(|| self.clone())
    }

    /// Returns the stable interactive id, when present and textual.
    #[must_use]
    pub fn id(&self) -> Option<&'a str> {
        self.object.get("id").and_then(Value::as_str)
    }

    /// Returns a typed property view when the value is a bind or StrRef.
    #[must_use]
    pub fn property_value(&self, key: &str) -> Option<JuiPropertyValue> {
        self.object.get(key).map(JuiPropertyValue::from_value)
    }

    /// Returns child elements from the `children` array.
    #[must_use]
    pub fn children(&self) -> Vec<JuiElement<'a>> {
        let mut children = Vec::new();
        let Some(Value::Array(values)) = self.object.get("children") else {
            return children;
        };
        for (index, value) in values.iter().enumerate() {
            let child_context = if self.context.is_embedded() {
                self.context
            } else {
                JuiElementContext::Child
            };
            if let Some(child) = Self::new_with_context(
                self.path.child_key("children").child_index(index),
                value,
                child_context,
                self.embedded,
            ) {
                children.push(child);
            }
        }
        children
    }

    /// Returns the immediate elements embedded in this element's
    /// `row_template` or `swap_views` properties.
    ///
    /// These are not folded into [`JuiElement::children`]: a list template is a
    /// tuple collection and `swap_views` is a project extension, not an
    /// engine child array. Use [`JuiElement::hierarchy_children`] when a
    /// consumer wants one editor-oriented hierarchy.
    #[must_use]
    pub fn embedded_elements(&self) -> Vec<JuiElement<'a>> {
        let mut elements = self
            .row_template()
            .into_iter()
            .filter_map(|cell| cell.element().cloned())
            .collect::<Vec<_>>();
        elements.extend(self.swap_views());
        if self.type_name().is_some_and(is_swap_view_type)
            && let Some(view @ Value::Object(view_object)) = self.object.get("view")
            && view_object.get("type").and_then(Value::as_str).is_some()
            && let Some(element) = Self::new_with_context(
                self.path.child_key("view"),
                view,
                JuiElementContext::ExternalSwapView,
                true,
            )
        {
            elements.push(element);
        }
        elements
    }

    /// Returns regular children followed by immediate embedded extension
    /// elements in document order by collection.
    #[must_use]
    pub fn hierarchy_children(&self) -> Vec<JuiElement<'a>> {
        let mut children = self.children();
        children.extend(self.embedded_elements());
        children
    }

    /// Returns the list's row-template cells, preserving each tuple's raw
    /// shape and the element's exact JSON path.
    #[must_use]
    pub fn row_template(&self) -> Vec<JuiListTemplateCell<'a>> {
        let Some(Value::Array(entries)) = self.object.get("row_template") else {
            return Vec::new();
        };
        entries
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let cell_path = self.path.child_key("row_template").child_index(index);
                let (element_path, element_value, width, variable, tuple) =
                    if let Value::Array(parts) = value {
                        let element_value = parts.first();
                        (
                            element_value.map(|_| cell_path.child_index(0)),
                            element_value,
                            parts.get(1).and_then(value_as_f64),
                            parts.get(2).and_then(Value::as_bool),
                            true,
                        )
                    } else if value.is_object() {
                        (Some(cell_path.clone()), Some(value), None, None, false)
                    } else {
                        (None, None, None, None, false)
                    };
                let element = element_path.zip(element_value).and_then(|(path, value)| {
                    Self::new_with_context(path, value, JuiElementContext::ListRowTemplate, true)
                });
                JuiListTemplateCell {
                    path: cell_path,
                    value,
                    element,
                    width,
                    variable,
                    tuple,
                }
            })
            .collect()
    }

    /// Returns elements from the external `swap_views` extension array.
    ///
    /// Only object entries with a string `type` are projected. Malformed
    /// entries remain available through [`JuiElement::raw`] and validation,
    /// but are not presented as editable elements that could not be safely
    /// addressed.
    #[must_use]
    pub fn swap_views(&self) -> Vec<JuiElement<'a>> {
        let Some(Value::Array(views)) = self.object.get("swap_views") else {
            return Vec::new();
        };
        views
            .iter()
            .enumerate()
            .filter_map(|(index, value)| {
                let object = value.as_object()?;
                object.get("type").and_then(Value::as_str)?;
                Self::new_with_context(
                    self.path.child_key("swap_views").child_index(index),
                    value,
                    JuiElementContext::ExternalSwapView,
                    true,
                )
            })
            .collect()
    }

    /// Returns string route identifiers from the external `swap_routes`
    /// extension array. Invalid entries are omitted but retained in `raw()`.
    #[must_use]
    pub fn swap_routes(&self) -> Vec<&'a str> {
        self.object
            .get("swap_routes")
            .and_then(Value::as_array)
            .into_iter()
            .flat_map(|routes| routes.iter())
            .filter_map(Value::as_str)
            .collect()
    }

    /// Returns the optional external swap identifier.
    #[must_use]
    pub fn swap_id(&self) -> Option<&'a str> {
        self.object.get("swap_id").and_then(Value::as_str)
    }

    /// Checks whether this object contains the recognized external swap
    /// extension shape (`swap_views`, `swap_routes`, or `swap_id`).
    #[must_use]
    pub fn has_swap_extension(&self) -> bool {
        self.object.contains_key("swap_views")
            || self.object.contains_key("swap_routes")
            || self.object.contains_key("swap_id")
    }

    /// Returns extension properties recognized by the editor while keeping
    /// them outside the engine's known property vocabulary.
    #[must_use]
    pub fn extension_properties(&self) -> Vec<(&'a str, &'a Value)> {
        self.object
            .iter()
            .filter(|(key, _)| is_external_extension_key(key))
            .map(|(key, value)| (key.as_str(), value))
            .collect()
    }

    /// Returns the element's draw-list primitives.
    #[must_use]
    pub fn draw_primitives(&self) -> Vec<JuiDrawPrimitive<'a>> {
        let mut primitives = Vec::new();
        let Some(Value::Array(values)) = self.object.get("draw_list") else {
            return primitives;
        };
        for (index, value) in values.iter().enumerate() {
            if let Value::Object(object) = value {
                primitives.push(JuiDrawPrimitive {
                    path: self.path.child_key("draw_list").child_index(index),
                    value,
                    object,
                });
            }
        }
        primitives
    }

    /// Returns this element's draw list using the canonical `NuiDrawList`
    /// name.
    #[must_use]
    pub fn draw_list(&self) -> NuiDrawList<'a> {
        self.draw_primitives()
    }

    /// Returns properties that are not in the known current-build vocabulary.
    #[must_use]
    pub fn unknown_properties(&self) -> Vec<(&'a str, &'a Value)> {
        self.object
            .iter()
            .filter(|(key, _)| !known_element_key(key))
            .map(|(key, value)| (key.as_str(), value))
            .collect()
    }
}

/// A borrowed semantic view of the top-level JUI window object.
#[derive(Debug, Clone, Copy)]
pub struct JuiWindow<'a> {
    value:  &'a Value,
    object: &'a Map<String, Value>,
}

/// Canonical semantic name for a borrowed NUI window view.
pub type NuiWindow<'a> = JuiWindow<'a>;

/// Canonical semantic name for a borrowed NUI element view.
pub type NuiElement<'a> = JuiElement<'a>;

/// Canonical semantic name for a borrowed NUI layout view.
pub type NuiLayout<'a> = JuiElement<'a>;

/// Canonical semantic name for a borrowed NUI widget view.
pub type NuiWidget<'a> = JuiElement<'a>;

/// Canonical semantic name for a list widget view.
pub type NuiList<'a> = JuiElement<'a>;

/// Canonical semantic name for a combo widget view.
pub type NuiCombo<'a> = JuiElement<'a>;

/// Canonical semantic name for a tab-bar widget view.
pub type NuiTabBar<'a> = JuiElement<'a>;

/// Canonical semantic name for a chart widget view.
pub type NuiChart<'a> = JuiElement<'a>;

/// Canonical semantic name for a view in the external `swap_views` shape.
pub type NuiSwapView<'a> = JuiElement<'a>;

/// Canonical semantic name for a NUI bind expression.
pub type NuiBind = JuiBind;

/// Canonical semantic name for a localization StrRef.
pub type NuiStrRef = StrRef;

/// Canonical semantic name for a borrowed NUI draw list.
pub type NuiDrawList<'a> = Vec<JuiDrawPrimitive<'a>>;

impl<'a> JuiWindow<'a> {
    fn new(value: &'a Value) -> Option<Self> {
        let object = value.as_object()?;
        Some(Self {
            value,
            object,
        })
    }

    /// Returns the raw JSON value for this window.
    #[must_use]
    pub fn raw(&self) -> &'a Value {
        self.value
    }

    /// Returns a raw top-level property.
    #[must_use]
    pub fn property(&self, key: &str) -> Option<&'a Value> {
        self.object.get(key)
    }

    /// Returns the top-level version number.
    #[must_use]
    pub fn version(&self) -> Option<u64> {
        self.object.get("version").and_then(Value::as_u64)
    }

    /// Returns the window title as a typed property value.
    #[must_use]
    pub fn title(&self) -> Option<JuiPropertyValue> {
        self.object.get("title").map(JuiPropertyValue::from_value)
    }

    /// Returns the top-level geometry rectangle when it is a literal object.
    #[must_use]
    pub fn geometry(&self) -> Option<JuiRect> {
        self.object.get("geometry").and_then(JuiRect::from_value)
    }

    /// Returns the root layout/control element.
    #[must_use]
    pub fn root(&self) -> Option<JuiElement<'a>> {
        self.object.get("root").and_then(|value| {
            JuiElement::new_with_context(
                JuiPath::root().child_key("root"),
                value,
                JuiElementContext::Root,
                false,
            )
        })
    }

    /// Returns top-level properties not in the known current-build vocabulary.
    #[must_use]
    pub fn unknown_properties(&self) -> Vec<(&'a str, &'a Value)> {
        self.object
            .iter()
            .filter(|(key, _)| !known_window_key(key))
            .map(|(key, value)| (key.as_str(), value))
            .collect()
    }
}

/// A NUI bind expression and its optional conversion flags.
#[derive(Debug, Clone, PartialEq)]
pub struct JuiBind {
    /// Runtime bind name.
    pub name:             String,
    /// NUI numeric conversion flags.
    pub number_flags:     Option<i64>,
    /// Decimal precision for numeric conversion.
    pub number_precision: Option<i64>,
    /// NUI text conversion flags.
    pub text_flags:       Option<i64>,
    /// Unknown bind-object members retained by the semantic view.
    pub extra:            Map<String, Value>,
}

impl JuiBind {
    /// Attempts to interpret a JSON value as a bind object.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let name = object.get("bind")?.as_str()?.to_string();
        Some(Self {
            name,
            number_flags: object.get("number_flags").and_then(value_as_i64),
            number_precision: object.get("number_precision").and_then(value_as_i64),
            text_flags: object.get("text_flags").and_then(value_as_i64),
            extra: object
                .iter()
                .filter(|(key, _)| {
                    !matches!(
                        key.as_str(),
                        "bind" | "number_flags" | "number_precision" | "text_flags"
                    )
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        })
    }
}

/// A typed semantic view over a JSON property value.
#[derive(Debug, Clone, PartialEq)]
pub enum JuiPropertyValue {
    /// A literal value, retained as raw JSON.
    Literal(Value),
    /// A runtime bind expression.
    Bind(JuiBind),
    /// A localization StrRef value.
    StrRef(StrRef),
}

impl JuiPropertyValue {
    /// Converts a raw JSON value into a literal, bind, or StrRef view.
    #[must_use]
    pub fn from_value(value: &Value) -> Self {
        if let Some(bind) = JuiBind::from_value(value) {
            return Self::Bind(bind);
        }
        if let Some(object) = value.as_object()
            && let Some(strref) = object.get("strref").and_then(Value::as_u64)
            && let Ok(strref) = StrRef::try_from(strref)
        {
            return Self::StrRef(strref);
        }
        Self::Literal(value.clone())
    }

    /// Returns the literal JSON value when this is not a bind or StrRef.
    #[must_use]
    pub fn as_literal(&self) -> Option<&Value> {
        match self {
            Self::Literal(value) => Some(value),
            Self::Bind(_) | Self::StrRef(_) => None,
        }
    }

    /// Returns the bind when this property is dynamic.
    #[must_use]
    pub fn as_bind(&self) -> Option<&JuiBind> {
        match self {
            Self::Bind(bind) => Some(bind),
            Self::Literal(_) | Self::StrRef(_) => None,
        }
    }

    /// Returns the StrRef when this property is localized by table id.
    #[must_use]
    pub fn as_strref(&self) -> Option<StrRef> {
        match self {
            Self::StrRef(strref) => Some(*strref),
            Self::Literal(_) | Self::Bind(_) => None,
        }
    }
}

/// A four-component JUI rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JuiRect {
    /// Horizontal origin.
    pub x: f64,
    /// Vertical origin.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
}

impl JuiRect {
    /// Attempts to read a rectangle from `{x,y,w,h}` JSON members.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        Some(Self {
            x: value_as_f64(object.get("x")?)?,
            y: value_as_f64(object.get("y")?)?,
            w: value_as_f64(object.get("w")?)?,
            h: value_as_f64(object.get("h")?)?,
        })
    }
}

/// A two-component JUI vector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JuiVec2 {
    /// Horizontal component.
    pub x: f64,
    /// Vertical component.
    pub y: f64,
}

impl JuiVec2 {
    /// Attempts to read a vector from `{x,y}` JSON members.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        Some(Self {
            x: value_as_f64(object.get("x")?)?,
            y: value_as_f64(object.get("y")?)?,
        })
    }
}

/// An RGBA JUI color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JuiColor {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Alpha channel.
    pub a: u8,
}

impl JuiColor {
    /// Attempts to read an RGBA color from `{r,g,b,a}` members.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        Some(Self {
            r: value_as_u8(object.get("r")?)?,
            g: value_as_u8(object.get("g")?)?,
            b: value_as_u8(object.get("b")?)?,
            a: object.get("a").and_then(value_as_u8).unwrap_or(255),
        })
    }
}

/// A borrowed draw-list primitive.
#[derive(Debug, Clone)]
pub struct JuiDrawPrimitive<'a> {
    path:   JuiPath,
    value:  &'a Value,
    object: &'a Map<String, Value>,
}

impl<'a> JuiDrawPrimitive<'a> {
    /// Returns the primitive JSON path.
    #[must_use]
    pub fn path(&self) -> &JuiPath {
        &self.path
    }

    /// Returns the raw JSON value for this draw-list primitive.
    #[must_use]
    pub fn raw(&self) -> &'a Value {
        self.value
    }

    /// Returns the numeric primitive type when present.
    #[must_use]
    pub fn type_code(&self) -> Option<i64> {
        self.object.get("type").and_then(value_as_i64)
    }

    /// Returns the recognized or unknown primitive kind.
    #[must_use]
    pub fn kind(&self) -> JuiDrawPrimitiveKind {
        self.type_code()
            .map(JuiDrawPrimitiveKind::from_code)
            .unwrap_or(JuiDrawPrimitiveKind::Unknown(-1))
    }

    /// Returns a raw primitive property.
    #[must_use]
    pub fn property(&self, key: &str) -> Option<&'a Value> {
        self.object.get(key)
    }
}

/// A draw-list primitive kind from the current NUI vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JuiDrawPrimitiveKind {
    /// Polyline primitive (wire type `0`).
    Polyline,
    /// Curve primitive (wire type `1`).
    Curve,
    /// Circle primitive (wire type `2`).
    Circle,
    /// Arc primitive (wire type `3`).
    Arc,
    /// Text primitive (wire type `4`).
    Text,
    /// Image primitive (wire type `5`).
    Image,
    /// Line primitive (wire type `6`).
    Line,
    /// Rectangle primitive (wire type `7`).
    Rect,
    /// An unknown numeric primitive kind.
    Unknown(i64),
}

impl JuiDrawPrimitiveKind {
    /// Converts a wire-format numeric type into a semantic kind.
    #[must_use]
    pub const fn from_code(code: i64) -> Self {
        match code {
            0 => Self::Polyline,
            1 => Self::Curve,
            2 => Self::Circle,
            3 => Self::Arc,
            4 => Self::Text,
            5 => Self::Image,
            6 => Self::Line,
            7 => Self::Rect,
            other => Self::Unknown(other),
        }
    }

    /// Returns the numeric wire-format type code.
    #[must_use]
    pub const fn code(self) -> i64 {
        match self {
            Self::Polyline => 0,
            Self::Curve => 1,
            Self::Circle => 2,
            Self::Arc => 3,
            Self::Text => 4,
            Self::Image => 5,
            Self::Line => 6,
            Self::Rect => 7,
            Self::Unknown(code) => code,
        }
    }
}

/// Severity of a JUI semantic diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum JuiSeverity {
    /// The document has a structural or type error.
    Error,
    /// The document is readable but may not work on the target client.
    Warning,
    /// Informational context for an editor or audit.
    Info,
}

/// A validation or compatibility diagnostic tied to an optional JSON path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JuiDiagnostic {
    /// Stable diagnostic code.
    pub code:     String,
    /// Diagnostic severity.
    pub severity: JuiSeverity,
    /// Human-readable explanation.
    pub message:  String,
    /// Location in the raw document, when known.
    pub path:     Option<JuiPath>,
}

impl JuiDiagnostic {
    fn new(
        code: impl Into<String>,
        severity: JuiSeverity,
        message: impl Into<String>,
        path: Option<JuiPath>,
    ) -> Self {
        Self {
            code: code.into(),
            severity,
            message: message.into(),
            path,
        }
    }

    /// Checks whether this diagnostic blocks serialization/save operations.
    ///
    /// Current validation errors represent malformed structure or values that
    /// cannot be interpreted safely. Warnings and informational diagnostics
    /// preserve enough raw information to remain saveable.
    #[must_use]
    pub fn save_blocking(&self) -> bool {
        self.severity == JuiSeverity::Error
    }
}

/// A target game build used for JUI compatibility diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JuiGameBuild {
    /// Engine build family, such as `8193`.
    pub build:   u32,
    /// Engine build minor, such as `37`.
    pub minor:   u32,
    /// Optional patch/release number, such as `17`.
    pub release: u32,
}

impl JuiGameBuild {
    /// Creates a game build identifier.
    #[must_use]
    pub const fn new(build: u32, minor: u32, release: u32) -> Self {
        Self {
            build,
            minor,
            release,
        }
    }
}

impl fmt::Display for JuiGameBuild {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}-{}", self.build, self.minor, self.release)
    }
}

/// Current NUI fixture/build provenance used by this crate.
pub const CURRENT_JUI_GAME_BUILD: JuiGameBuild = JuiGameBuild::new(8193, 37, 17);

/// Options controlling semantic JUI validation.
#[derive(Debug, Clone, Default)]
pub struct JuiValidationOptions {
    /// Optional target build for compatibility diagnostics.
    pub target_build: Option<JuiGameBuild>,
}

impl JuiValidationOptions {
    /// Creates validation options targeting a specific game build.
    #[must_use]
    pub const fn for_target(target_build: JuiGameBuild) -> Self {
        Self {
            target_build: Some(target_build),
        }
    }
}

/// Kind of resource referenced by a JUI document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JuiResourceKind {
    /// Image/texture resource.
    Image,
    /// TTF or bitmap font resource.
    Font,
    /// Localization string reference rather than a file resource.
    StrRef,
}

/// How a discovered JUI reference obtains its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JuiReferenceValue {
    /// A literal value authored in the document.
    Literal,
    /// A value supplied by a runtime bind.
    Bind,
    /// A literal localization string reference number.
    StrRef,
}

/// A static or bind-backed JUI resource reference.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct JuiResourceReference {
    /// JSON path containing the reference.
    pub path:            JuiPath,
    /// Property name that owns the reference.
    pub property:        String,
    /// Semantic resource class.
    pub kind:            JuiResourceKind,
    /// Static resource name, when the value is a literal string.
    pub name:            Option<String>,
    /// Runtime bind name, when the value is dynamic.
    pub bind:            Option<String>,
    /// Typed localization string reference number, when present.
    pub str_ref:         Option<StrRef>,
    /// Whether the reference is literal, bind-backed, or a StrRef value.
    pub value:           JuiReferenceValue,
    /// Candidate NWN resource types in lookup order.
    pub candidate_types: Vec<ResType>,
}

impl JuiResourceReference {
    /// Checks whether the reference is runtime-bind driven.
    #[must_use]
    pub fn is_dynamic(&self) -> bool {
        self.bind.is_some()
    }

    /// Checks whether the reference is a literal value.
    #[must_use]
    pub fn is_literal(&self) -> bool {
        matches!(
            self.value,
            JuiReferenceValue::Literal | JuiReferenceValue::StrRef
        )
    }

    /// Checks whether the reference is a localization StrRef.
    #[must_use]
    pub fn is_strref(&self) -> bool {
        matches!(self.kind, JuiResourceKind::StrRef)
    }

    /// Returns the JSON pointer for this reference.
    #[must_use]
    pub fn json_pointer(&self) -> String {
        self.path.to_json_pointer()
    }
}

/// A resource reference together with the first resolved manager entry, when
/// available.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JuiResolvedResource {
    /// Discovered source reference.
    pub reference: JuiResourceReference,
    /// Resolved resource identity, if a static name was found.
    pub resolved:  Option<ResolvedResRef>,
}

const IMAGE_RESOURCE_TYPES: &[ResType] = &[
    ResType(2081), // JPG
    ResType(3),    // TGA
    ResType(2080), // PNG
    ResType(2079), // GIF
    ResType(2071), // WBM
    ResType(2033), // DDS
];
// Keep this order in lockstep with the native viewer: modern skins use TTF,
// while older installs and authored documents may still point at FNT bitmap
// fonts.  The authored spelling remains in `JuiResourceReference::name`; the
// extension only constrains which candidate is attempted during resolution.
const FONT_RESOURCE_TYPES: &[ResType] = &[ResType(2074), ResType(2005)]; // TTF, FNT

/// Resolves a JUI image or font name for one candidate type. A bare name such
/// as `nui_test` follows normal search order. A filename such as `nui_test.tga`
/// must match the candidate extension. The returned [`ResolvedResRef`] is
/// normalized without changing the original spelling.
fn resolved_jui_reference(name: &str, candidate_type: ResType) -> Option<ResolvedResRef> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }

    if let Some((base, extension)) = name.rsplit_once('.') {
        let extension = extension.to_ascii_lowercase();
        let explicit_type = match extension.as_str() {
            "jpg" | "jpeg" if candidate_type == ResType(2081) => Some(candidate_type),
            "tga" if candidate_type == ResType(3) => Some(candidate_type),
            "png" if candidate_type == ResType(2080) => Some(candidate_type),
            "gif" if candidate_type == ResType(2079) => Some(candidate_type),
            "wbm" if candidate_type == ResType(2071) => Some(candidate_type),
            "dds" if candidate_type == ResType(2033) => Some(candidate_type),
            "ttf" if candidate_type == ResType(2074) => Some(candidate_type),
            "fnt" if candidate_type == ResType(2005) => Some(candidate_type),
            _ => None,
        };
        let known_extension = matches!(
            extension.as_str(),
            "jpg" | "jpeg" | "tga" | "png" | "gif" | "wbm" | "dds" | "ttf" | "fnt"
        );
        if known_extension {
            return explicit_type
                .and_then(|res_type| ResolvedResRef::new(base.to_owned(), res_type).ok());
        }
    }

    // A name with an unrecognized extension is treated as a bare resref.  In
    // practice ResolvedResRef rejects the dot, which is preferable to
    // silently stripping a project-specific suffix and resolving the wrong
    // resource.
    ResolvedResRef::new(name.to_owned(), candidate_type).ok()
}

/// Common imports for JUI consumers.
pub mod prelude {
    pub use crate::jui::{
        CURRENT_JUI_GAME_BUILD, JUI_RES_TYPE, JuiBind, JuiColor, JuiDiagnostic, JuiDrawPrimitive,
        JuiDrawPrimitiveKind, JuiElement, JuiElementContext, JuiElementKind, JuiError, JuiFile,
        JuiGameBuild, JuiListTemplateCell, JuiPath, JuiPathSegment, JuiPropertyValue, JuiRect,
        JuiReferenceValue, JuiResolvedResource, JuiResourceKind, JuiResourceReference, JuiResult,
        JuiSeverity, JuiValidationOptions, JuiVec2, JuiWindow, NuiBind, NuiChart, NuiCombo,
        NuiDrawList, NuiElement, NuiLayout, NuiList, NuiListTemplateCell, NuiStrRef, NuiSwapView,
        NuiTabBar, NuiWidget, NuiWindow, parse_jui, parse_jui_bytes, read_jui, write_jui,
    };
}

fn resource_reference_from_value(
    path: JuiPath,
    property: &str,
    kind: JuiResourceKind,
    value: &Value,
) -> Option<JuiResourceReference> {
    let property_value = JuiPropertyValue::from_value(value);
    let (name, bind, str_ref, value_kind) = match property_value {
        JuiPropertyValue::Literal(Value::String(name)) if !name.is_empty() => {
            (Some(name), None, None, JuiReferenceValue::Literal)
        }
        JuiPropertyValue::Bind(bind) => (None, Some(bind.name), None, JuiReferenceValue::Bind),
        JuiPropertyValue::StrRef(str_ref) => (None, None, Some(str_ref), JuiReferenceValue::StrRef),
        JuiPropertyValue::Literal(_) => (None, None, None, JuiReferenceValue::Literal),
    };
    if matches!(kind, JuiResourceKind::StrRef)
        && !matches!(
            value_kind,
            JuiReferenceValue::Bind | JuiReferenceValue::StrRef
        )
    {
        return None;
    }
    if name.is_none() && bind.is_none() && str_ref.is_none() {
        return None;
    }
    let candidate_types = match kind {
        JuiResourceKind::Image => IMAGE_RESOURCE_TYPES.to_vec(),
        JuiResourceKind::Font => FONT_RESOURCE_TYPES.to_vec(),
        JuiResourceKind::StrRef => Vec::new(),
    };
    Some(JuiResourceReference {
        path,
        property: property.to_string(),
        kind,
        name,
        bind,
        str_ref,
        value: value_kind,
        candidate_types,
    })
}

fn collect_strref_references(
    value: &Value,
    path: JuiPath,
    parent_kind: Option<JuiElementKind>,
    references: &mut Vec<JuiResourceReference>,
) {
    match value {
        Value::Object(object) => {
            let kind = object
                .get("type")
                .and_then(Value::as_str)
                .map(JuiElementKind::from_name);
            for (key, child) in object {
                let child_path = path.child_key(key);
                let property_value = JuiPropertyValue::from_value(child);
                let is_strref_reference = match property_value {
                    JuiPropertyValue::StrRef(_) => true,
                    JuiPropertyValue::Bind(_) => {
                        is_strref_bind_property(kind.as_ref().or(parent_kind.as_ref()), key)
                    }
                    JuiPropertyValue::Literal(_) => false,
                };
                if is_strref_reference
                    && let Some(reference) = resource_reference_from_value(
                        child_path.clone(),
                        key,
                        JuiResourceKind::StrRef,
                        child,
                    )
                {
                    references.push(reference);
                }
                collect_strref_references(child, child_path, kind.clone(), references);
            }
        }
        Value::Array(array) => {
            for (index, child) in array.iter().enumerate() {
                collect_strref_references(
                    child,
                    path.child_index(index),
                    parent_kind.clone(),
                    references,
                );
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn is_strref_bind_property(kind: Option<&JuiElementKind>, key: &str) -> bool {
    match key {
        "title" | "tooltip" | "disabled_tooltip" | "text" => true,
        "label" => !matches!(
            kind,
            Some(JuiElementKind::Image | JuiElementKind::ButtonImage)
        ),
        "value" => matches!(
            kind,
            Some(JuiElementKind::Label | JuiElementKind::Text | JuiElementKind::TextEdit)
        ),
        _ => false,
    }
}

fn collect_resource_references(
    value: &Value,
    path: JuiPath,
    references: &mut Vec<JuiResourceReference>,
) {
    let Some(object) = value.as_object() else {
        return;
    };
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .map(JuiElementKind::from_name);

    if let Some(value) = object.get("font")
        && let Some(reference) = resource_reference_from_value(
            path.child_key("font"),
            "font",
            JuiResourceKind::Font,
            value,
        )
    {
        references.push(reference);
    }

    if matches!(kind, Some(JuiElementKind::Image))
        && let Some(value) = object.get("value")
        && let Some(reference) = resource_reference_from_value(
            path.child_key("value"),
            "value",
            JuiResourceKind::Image,
            value,
        )
    {
        references.push(reference);
    }
    if matches!(kind, Some(JuiElementKind::ButtonImage))
        && let Some(value) = object.get("label")
        && let Some(reference) = resource_reference_from_value(
            path.child_key("label"),
            "label",
            JuiResourceKind::Image,
            value,
        )
    {
        references.push(reference);
    }

    if let Some(Value::Array(draw_list)) = object.get("draw_list") {
        for (index, primitive) in draw_list.iter().enumerate() {
            let Some(primitive_object) = primitive.as_object() else {
                continue;
            };
            let primitive_path = path.child_key("draw_list").child_index(index);
            let primitive_kind = primitive_object
                .get("type")
                .and_then(value_as_i64)
                .map(JuiDrawPrimitiveKind::from_code);
            if matches!(primitive_kind, Some(JuiDrawPrimitiveKind::Image))
                && let Some(value) = primitive_object.get("image")
                && let Some(reference) = resource_reference_from_value(
                    primitive_path.child_key("image"),
                    "image",
                    JuiResourceKind::Image,
                    value,
                )
            {
                references.push(reference);
            }
            if matches!(primitive_kind, Some(JuiDrawPrimitiveKind::Text))
                && let Some(value) = primitive_object.get("font")
                && let Some(reference) = resource_reference_from_value(
                    primitive_path.child_key("font"),
                    "font",
                    JuiResourceKind::Font,
                    value,
                )
            {
                references.push(reference);
            }
        }
    }

    if let Some(Value::Array(children)) = object.get("children") {
        for (index, child) in children.iter().enumerate() {
            collect_resource_references(
                child,
                path.child_key("children").child_index(index),
                references,
            );
        }
    }

    // List row-template elements and project-level swap views are separate
    // structural collections rather than ordinary `children`. They still
    // own fonts, images, and draw-list references and therefore must be
    // traversed for resource discovery.
    for (embedded_path, embedded) in embedded_element_values(object, &path) {
        collect_resource_references(embedded, embedded_path, references);
    }
}

/// Returns element-valued entries from the two supported embedded shapes.
///
/// The returned paths point at the element object itself. For the current
/// list representation this is tuple slot zero (`row_template/<index>/0`),
/// while the legacy object representation uses `row_template/<index>`.
fn embedded_element_values<'a>(
    object: &'a Map<String, Value>,
    path: &JuiPath,
) -> Vec<(JuiPath, &'a Value)> {
    let mut values = Vec::new();
    if let Some(Value::Array(entries)) = object.get("row_template") {
        for (index, entry) in entries.iter().enumerate() {
            let entry_path = path.child_key("row_template").child_index(index);
            match entry {
                Value::Array(parts) => {
                    if let Some(value @ Value::Object(_)) = parts.first() {
                        values.push((entry_path.child_index(0), value));
                    }
                }
                Value::Object(_) => values.push((entry_path, entry)),
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
            }
        }
    }
    if let Some(Value::Array(views)) = object.get("swap_views") {
        for (index, value) in views.iter().enumerate() {
            if value
                .as_object()
                .and_then(|view| view.get("type"))
                .and_then(Value::as_str)
                .is_some()
            {
                values.push((path.child_key("swap_views").child_index(index), value));
            }
        }
    }
    // The reference tool also accepts a single `view` payload on an explicit
    // swap-view wrapper. Keep this narrow so arbitrary user data named
    // `view` is not silently interpreted as an element.
    if object
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(is_swap_view_type)
        && let Some(value @ Value::Object(view)) = object.get("view")
        && view.get("type").and_then(Value::as_str).is_some()
    {
        values.push((path.child_key("view"), value));
    }
    values
}

fn validate_value(value: &Value, options: &JuiValidationOptions) -> Vec<JuiDiagnostic> {
    let mut diagnostics = Vec::new();
    if let Some(target_build) = options.target_build
        && target_build != CURRENT_JUI_GAME_BUILD
    {
        diagnostics.push(JuiDiagnostic::new(
            "jui.unsupported-target",
            JuiSeverity::Warning,
            format!(
                "JUI semantic support is established only for target {}; target {} is unsupported",
                CURRENT_JUI_GAME_BUILD, target_build
            ),
            None,
        ));
    }

    let Some(object) = value.as_object() else {
        diagnostics.push(JuiDiagnostic::new(
            "jui.root-not-object",
            JuiSeverity::Error,
            "JUI document must be a JSON object",
            None,
        ));
        return diagnostics;
    };

    match object.get("version") {
        Some(version) => match version.as_u64() {
            Some(1) => {}
            Some(other) if other > 1 => diagnostics.push(JuiDiagnostic::new(
                "jui.future-version",
                JuiSeverity::Warning,
                format!("JUI version {other} is newer than the supported version 1"),
                Some(JuiPath::root().child_key("version")),
            )),
            Some(other) => diagnostics.push(JuiDiagnostic::new(
                "jui.unsupported-version",
                JuiSeverity::Error,
                format!("JUI version {other} is not supported"),
                Some(JuiPath::root().child_key("version")),
            )),
            None => diagnostics.push(JuiDiagnostic::new(
                "jui.version-not-integer",
                JuiSeverity::Error,
                "JUI version must be an integer",
                Some(JuiPath::root().child_key("version")),
            )),
        },
        None => diagnostics.push(JuiDiagnostic::new(
            "jui.missing-version",
            JuiSeverity::Error,
            "JUI document is missing its version",
            Some(JuiPath::root()),
        )),
    }

    let Some(root) = object.get("root") else {
        diagnostics.push(JuiDiagnostic::new(
            "jui.missing-root",
            JuiSeverity::Error,
            "JUI document is missing its root layout",
            Some(JuiPath::root()),
        ));
        return diagnostics;
    };
    // Validate known top-level value wrappers (title/font/geometry and
    // constraints) without inspecting arbitrary extension properties.  Raw
    // unknown members are intentionally opaque: they must round-trip without
    // diagnostics merely because their payload happens to contain a key such
    // as `bind` or `strref`.
    for (key, child) in object {
        if key != "root" && known_window_key(key) {
            validate_embedded_values(child, JuiPath::root().child_key(key), &mut diagnostics);
        }
    }
    let mut ids = HashSet::new();
    validate_element(
        root,
        JuiPath::root().child_key("root"),
        true,
        &mut ids,
        &mut diagnostics,
    );
    diagnostics
}

fn validate_element(
    value: &Value,
    path: JuiPath,
    is_root: bool,
    ids: &mut HashSet<String>,
    diagnostics: &mut Vec<JuiDiagnostic>,
) {
    let Some(object) = value.as_object() else {
        diagnostics.push(JuiDiagnostic::new(
            if is_root {
                "jui.root-not-object"
            } else {
                "jui.child-not-object"
            },
            JuiSeverity::Error,
            "NUI elements must be JSON objects",
            Some(path),
        ));
        return;
    };

    let kind = match object.get("type") {
        Some(Value::String(name)) => {
            let kind = JuiElementKind::from_name(name);
            if !kind.is_known() {
                diagnostics.push(JuiDiagnostic::new(
                    "jui.unknown-element-kind",
                    JuiSeverity::Warning,
                    format!("unknown NUI element kind {name:?} is preserved as raw JSON"),
                    Some(path.clone().child_key("type")),
                ));
            }
            kind
        }
        Some(_) => {
            diagnostics.push(JuiDiagnostic::new(
                "jui.type-not-string",
                if is_root {
                    JuiSeverity::Error
                } else {
                    JuiSeverity::Warning
                },
                "NUI element type must be a string",
                Some(path.clone().child_key("type")),
            ));
            JuiElementKind::Unknown(String::new())
        }
        None => {
            diagnostics.push(JuiDiagnostic::new(
                "jui.missing-element-type",
                if is_root {
                    JuiSeverity::Error
                } else {
                    JuiSeverity::Warning
                },
                "NUI element is missing its type",
                Some(path.clone()),
            ));
            JuiElementKind::Unknown(String::new())
        }
    };

    if let Some(id) = object.get("id") {
        if let Some(id) = id.as_str() {
            if !ids.insert(id.to_string()) {
                diagnostics.push(JuiDiagnostic::new(
                    "jui.duplicate-id",
                    JuiSeverity::Warning,
                    format!("NUI element id {id:?} is duplicated"),
                    Some(path.child_key("id")),
                ));
            }
        } else {
            diagnostics.push(JuiDiagnostic::new(
                "jui.id-not-string",
                JuiSeverity::Warning,
                "NUI element id must be a string",
                Some(path.clone().child_key("id")),
            ));
        }
    }

    validate_known_properties(object, &path, diagnostics);
    for (key, child) in object {
        if known_element_key(key)
            && !matches!(key.as_str(), "children" | "row_template" | "draw_list")
        {
            validate_embedded_values(child, path.child_key(key), diagnostics);
        }
    }

    match object.get("children") {
        Some(Value::Array(children)) => {
            for (index, child) in children.iter().enumerate() {
                validate_element(
                    child,
                    path.child_key("children").child_index(index),
                    false,
                    ids,
                    diagnostics,
                );
            }
        }
        Some(_) => diagnostics.push(JuiDiagnostic::new(
            "jui.children-not-array",
            JuiSeverity::Error,
            "NUI children must be an array",
            Some(path.child_key("children")),
        )),
        None => {}
    }

    validate_row_template(object, &path, ids, diagnostics);
    validate_swap_extension(object, &path, ids, diagnostics);

    if let Some(Value::Array(draw_list)) = object.get("draw_list") {
        for (index, primitive) in draw_list.iter().enumerate() {
            let primitive_path = path.child_key("draw_list").child_index(index);
            let Some(primitive_object) = primitive.as_object() else {
                diagnostics.push(JuiDiagnostic::new(
                    "jui.draw-primitive-not-object",
                    JuiSeverity::Error,
                    "draw_list entries must be objects",
                    Some(primitive_path),
                ));
                continue;
            };
            match primitive_object.get("type").and_then(value_as_i64) {
                Some(code)
                    if matches!(
                        JuiDrawPrimitiveKind::from_code(code),
                        JuiDrawPrimitiveKind::Unknown(_)
                    ) =>
                {
                    diagnostics.push(JuiDiagnostic::new(
                        "jui.unknown-draw-primitive",
                        JuiSeverity::Warning,
                        format!("unknown NUI draw-list primitive type {code} is preserved"),
                        Some(primitive_path.child_key("type")),
                    ));
                }
                Some(_) => {}
                None => diagnostics.push(JuiDiagnostic::new(
                    "jui.draw-primitive-type-invalid",
                    JuiSeverity::Warning,
                    "draw-list primitive type must be an integer",
                    Some(primitive_path.child_key("type")),
                )),
            }
        }
    } else if object.contains_key("draw_list") {
        diagnostics.push(JuiDiagnostic::new(
            "jui.draw-list-not-array",
            JuiSeverity::Error,
            "draw_list must be an array",
            Some(path.child_key("draw_list")),
        ));
    }

    let _ = kind;
}

fn validate_row_template(
    object: &Map<String, Value>,
    path: &JuiPath,
    ids: &mut HashSet<String>,
    diagnostics: &mut Vec<JuiDiagnostic>,
) {
    let Some(value) = object.get("row_template") else {
        return;
    };
    let Some(entries) = value.as_array() else {
        diagnostics.push(JuiDiagnostic::new(
            "jui.row-template-not-array",
            JuiSeverity::Error,
            "row_template must be an array",
            Some(path.child_key("row_template")),
        ));
        return;
    };
    for (index, entry) in entries.iter().enumerate() {
        let entry_path = path.child_key("row_template").child_index(index);
        let element = match entry {
            Value::Array(parts) => {
                if parts.len() < 3 {
                    diagnostics.push(JuiDiagnostic::new(
                        "jui.row-template-tuple-short",
                        JuiSeverity::Error,
                        "row_template tuple entries require an element, width, and variable flag",
                        Some(entry_path.clone()),
                    ));
                }
                if let Some(width) = parts.get(1)
                    && !width.is_number()
                    && JuiBind::from_value(width).is_none()
                {
                    diagnostics.push(JuiDiagnostic::new(
                        "jui.row-template-width-invalid",
                        JuiSeverity::Warning,
                        "row_template width must be numeric or bind-backed",
                        Some(entry_path.child_index(1)),
                    ));
                }
                if let Some(variable) = parts.get(2)
                    && !variable.is_boolean()
                    && JuiBind::from_value(variable).is_none()
                {
                    diagnostics.push(JuiDiagnostic::new(
                        "jui.row-template-variable-invalid",
                        JuiSeverity::Warning,
                        "row_template variable flag must be Boolean or bind-backed",
                        Some(entry_path.child_index(2)),
                    ));
                }
                parts
                    .first()
                    .map(|value| (entry_path.child_index(0), value))
            }
            Value::Object(_) => {
                // This object form is emitted by older authoring tools. It is
                // safe to traverse and should be retained exactly as written.
                Some((entry_path.clone(), entry))
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                diagnostics.push(JuiDiagnostic::new(
                    "jui.row-template-entry-invalid",
                    JuiSeverity::Error,
                    "row_template entries must be tuple arrays or element objects",
                    Some(entry_path),
                ));
                None
            }
        };
        let Some((element_path, element)) = element else {
            continue;
        };
        if !element.is_object() {
            diagnostics.push(JuiDiagnostic::new(
                "jui.row-template-element-invalid",
                JuiSeverity::Error,
                "row_template tuple slot zero must be an element object",
                Some(element_path),
            ));
            continue;
        }
        validate_element(element, element_path, false, ids, diagnostics);
    }
}

fn validate_swap_extension(
    object: &Map<String, Value>,
    path: &JuiPath,
    ids: &mut HashSet<String>,
    diagnostics: &mut Vec<JuiDiagnostic>,
) {
    if let Some(value) = object.get("swap_id")
        && !value.is_string()
    {
        diagnostics.push(JuiDiagnostic::new(
            "jui.swap-id-invalid",
            JuiSeverity::Warning,
            "external swap_id must be a string",
            Some(path.child_key("swap_id")),
        ));
    }
    if let Some(value) = object.get("swap_routes") {
        let Some(routes) = value.as_array() else {
            diagnostics.push(JuiDiagnostic::new(
                "jui.swap-routes-not-array",
                JuiSeverity::Warning,
                "external swap_routes must be an array of route identifiers",
                Some(path.child_key("swap_routes")),
            ));
            return;
        };
        for (index, route) in routes.iter().enumerate() {
            if !route.is_string() {
                diagnostics.push(JuiDiagnostic::new(
                    "jui.swap-route-invalid",
                    JuiSeverity::Warning,
                    "external swap route identifiers must be strings",
                    Some(path.child_key("swap_routes").child_index(index)),
                ));
            }
        }
    }
    if let Some(value) = object.get("swap_views") {
        let Some(views) = value.as_array() else {
            diagnostics.push(JuiDiagnostic::new(
                "jui.swap-views-not-array",
                JuiSeverity::Warning,
                "external swap_views must be an array of element objects",
                Some(path.child_key("swap_views")),
            ));
            return;
        };
        for (index, view) in views.iter().enumerate() {
            let view_path = path.child_key("swap_views").child_index(index);
            let Some(view_object) = view.as_object() else {
                diagnostics.push(JuiDiagnostic::new(
                    "jui.swap-view-not-object",
                    JuiSeverity::Warning,
                    "external swap_views entries must be element objects",
                    Some(view_path),
                ));
                continue;
            };
            if view_object.get("type").and_then(Value::as_str).is_none() {
                diagnostics.push(JuiDiagnostic::new(
                    "jui.swap-view-type-invalid",
                    JuiSeverity::Warning,
                    "external swap_views entries must provide a string type",
                    Some(view_path),
                ));
                continue;
            }
            validate_element(view, view_path, false, ids, diagnostics);
        }
    }
    if object
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(is_swap_view_type)
        && let Some(value) = object.get("view")
    {
        let view_path = path.child_key("view");
        if value.as_object().is_some() && value.get("type").and_then(Value::as_str).is_some() {
            validate_element(value, view_path, false, ids, diagnostics);
        } else {
            diagnostics.push(JuiDiagnostic::new(
                "jui.swap-view-invalid",
                JuiSeverity::Warning,
                "external swap-view payload must be an element object",
                Some(view_path),
            ));
        }
    }
}

fn validate_known_properties(
    object: &Map<String, Value>,
    path: &JuiPath,
    diagnostics: &mut Vec<JuiDiagnostic>,
) {
    for key in ["width", "height", "aspect", "margin", "padding"] {
        if let Some(value) = object.get(key)
            && !value.is_number()
            && JuiBind::from_value(value).is_none()
        {
            diagnostics.push(JuiDiagnostic::new(
                "jui.number-property-invalid",
                JuiSeverity::Warning,
                format!("NUI property {key:?} must be a number or bind"),
                Some(path.child_key(key)),
            ));
        }
    }
    for key in ["enabled", "visible", "encouraged", "border", "resizable"] {
        if let Some(value) = object.get(key)
            && !value.is_boolean()
            && JuiBind::from_value(value).is_none()
        {
            diagnostics.push(JuiDiagnostic::new(
                "jui.boolean-property-invalid",
                JuiSeverity::Warning,
                format!("NUI property {key:?} must be a Boolean or bind"),
                Some(path.child_key(key)),
            ));
        }
    }
}

fn validate_embedded_values(value: &Value, path: JuiPath, diagnostics: &mut Vec<JuiDiagnostic>) {
    match value {
        Value::Object(object) => {
            if object.contains_key("bind") {
                if object.get("bind").and_then(Value::as_str).is_none() {
                    diagnostics.push(JuiDiagnostic::new(
                        "jui.bind-name-invalid",
                        JuiSeverity::Warning,
                        "bind must be a string",
                        Some(path.child_key("bind")),
                    ));
                }
                for key in ["number_flags", "number_precision", "text_flags"] {
                    if let Some(flag) = object.get(key)
                        && value_as_i64(flag).is_none()
                    {
                        diagnostics.push(JuiDiagnostic::new(
                            "jui.bind-flag-invalid",
                            JuiSeverity::Warning,
                            format!("bind member {key:?} must be an integer"),
                            Some(path.child_key(key)),
                        ));
                    }
                }
                // Members other than the established bind fields are opaque
                // extensions and must not be recursively interpreted.
                return;
            }
            if let Some(strref) = object.get("strref") {
                if !strref.is_u64()
                    || strref
                        .as_u64()
                        .is_some_and(|value| value > u64::from(u32::MAX))
                {
                    diagnostics.push(JuiDiagnostic::new(
                        "jui.strref-invalid",
                        JuiSeverity::Warning,
                        "strref must be an unsigned 32-bit integer",
                        Some(path.child_key("strref")),
                    ));
                }
                return;
            }
            for (key, child) in object {
                validate_embedded_values(child, path.child_key(key), diagnostics);
            }
        }
        Value::Array(values) => {
            for (index, child) in values.iter().enumerate() {
                validate_embedded_values(child, path.child_index(index), diagnostics);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn known_window_key(key: &str) -> bool {
    matches!(
        key,
        "version"
            | "title"
            | "root"
            | "geometry"
            | "resizable"
            | "collapsed"
            | "closable"
            | "transparent"
            | "border"
            | "accepts_input"
            | "size_constraint"
            | "edge_constraint"
            | "font"
    )
}

fn known_element_key(key: &str) -> bool {
    matches!(
        key,
        "type"
            | "id"
            | "label"
            | "value"
            | "children"
            | "width"
            | "height"
            | "aspect"
            | "margin"
            | "padding"
            | "enabled"
            | "visible"
            | "tooltip"
            | "disabled_tooltip"
            | "encouraged"
            | "foreground_color"
            | "font"
            | "draw_list"
            | "draw_list_scissor"
            | "text_halign"
            | "text_valign"
            | "image_aspect"
            | "image_halign"
            | "image_valign"
            | "image_region"
            | "border"
            | "scrollbars"
            | "row_template"
            | "row_count"
            | "row_height"
            | "multiline"
            | "wordwrap"
            | "max"
            | "min"
            | "step"
            | "direction"
            | "elements"
            | "options"
            | "size_constraint"
            | "edge_constraint"
    )
}

fn is_external_extension_key(key: &str) -> bool {
    matches!(key, "swap_id" | "swap_routes" | "swap_views" | "view")
}

fn is_swap_view_type(type_name: &str) -> bool {
    matches!(
        type_name.to_ascii_lowercase().as_str(),
        "swap_view" | "swapview" | "nuiswap" | "nuiswapview"
    )
}

fn split_last_path(path: &JuiPath) -> Result<(JuiPath, JuiPathSegment), JuiMutationError> {
    let Some((last, parent)) = path.segments.split_last() else {
        return Err(JuiMutationError::InvalidChildPath {
            path: path.clone()
        });
    };
    Ok((JuiPath::from_segments(parent.to_vec()), last.clone()))
}

fn value_at<'a>(value: &'a Value, path: &JuiPath) -> Result<&'a Value, JuiMutationError> {
    let mut current = value;
    for segment in &path.segments {
        current = match segment {
            JuiPathSegment::Key(key) => match current {
                Value::Object(object) => {
                    object
                        .get(key)
                        .ok_or_else(|| JuiMutationError::PathNotFound {
                            path: path.clone()
                        })?
                }
                Value::Array(_) => {
                    return Err(JuiMutationError::ExpectedArray {
                        path: path.clone()
                    });
                }
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                    return Err(JuiMutationError::ExpectedObject {
                        path: path.clone()
                    });
                }
            },
            JuiPathSegment::Index(index) => match current {
                Value::Array(array) => {
                    array
                        .get(*index)
                        .ok_or_else(|| JuiMutationError::IndexOutOfBounds {
                            path:  path.clone(),
                            index: *index,
                        })?
                }
                Value::Object(object) => {
                    // RFC 6901 does not reserve numeric member names.  A
                    // pointer such as `/metadata/0` therefore addresses an
                    // object member when `metadata` is an object, while the
                    // same segment addresses array element zero when it is
                    // an array.  Keep this interpretation at traversal time
                    // rather than guessing from the pointer text alone.
                    object.get(&index.to_string()).ok_or_else(|| {
                        JuiMutationError::PathNotFound {
                            path: path.clone()
                        }
                    })?
                }
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                    return Err(JuiMutationError::ExpectedArray {
                        path: path.clone()
                    });
                }
            },
        };
    }
    Ok(current)
}

fn value_at_mut<'a>(
    value: &'a mut Value,
    path: &JuiPath,
) -> Result<&'a mut Value, JuiMutationError> {
    let mut current = value;
    for segment in &path.segments {
        current = match segment {
            JuiPathSegment::Key(key) => match current {
                Value::Object(object) => {
                    object
                        .get_mut(key)
                        .ok_or_else(|| JuiMutationError::PathNotFound {
                            path: path.clone()
                        })?
                }
                Value::Array(_) => {
                    return Err(JuiMutationError::ExpectedArray {
                        path: path.clone()
                    });
                }
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                    return Err(JuiMutationError::ExpectedObject {
                        path: path.clone()
                    });
                }
            },
            JuiPathSegment::Index(index) => match current {
                Value::Array(array) => {
                    array
                        .get_mut(*index)
                        .ok_or_else(|| JuiMutationError::IndexOutOfBounds {
                            path:  path.clone(),
                            index: *index,
                        })?
                }
                Value::Object(object) => object.get_mut(&index.to_string()).ok_or_else(|| {
                    JuiMutationError::PathNotFound {
                        path: path.clone()
                    }
                })?,
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                    return Err(JuiMutationError::ExpectedArray {
                        path: path.clone()
                    });
                }
            },
        };
    }
    Ok(current)
}

fn child_parent_and_index(child_path: &JuiPath) -> Result<(JuiPath, usize), JuiMutationError> {
    if child_path.segments.len() < 2 {
        return Err(JuiMutationError::InvalidChildPath {
            path: child_path.clone(),
        });
    }
    let index = match child_path.segments.last() {
        Some(JuiPathSegment::Index(index)) => *index,
        Some(JuiPathSegment::Key(_)) | None => {
            return Err(JuiMutationError::InvalidChildPath {
                path: child_path.clone(),
            });
        }
    };
    if !matches!(
        child_path.segments.get(child_path.segments.len() - 2),
        Some(JuiPathSegment::Key(key)) if key == "children"
    ) {
        return Err(JuiMutationError::InvalidChildPath {
            path: child_path.clone(),
        });
    }
    let parent_segments = child_path
        .segments
        .get(..child_path.segments.len() - 2)
        .ok_or_else(|| JuiMutationError::InvalidChildPath {
            path: child_path.clone(),
        })?;
    Ok((JuiPath::from_segments(parent_segments.to_vec()), index))
}

fn validate_insert_target(
    value: &Value,
    parent_path: &JuiPath,
    index: usize,
) -> Result<(), JuiMutationError> {
    let parent = value_at(value, parent_path)?.as_object().ok_or_else(|| {
        JuiMutationError::ExpectedObject {
            path: parent_path.clone(),
        }
    })?;
    let children_path = parent_path.child_key("children");
    match parent.get("children") {
        None => {
            if index != 0 {
                return Err(JuiMutationError::IndexOutOfBounds {
                    path: children_path,
                    index,
                });
            }
        }
        Some(Value::Array(children)) if index <= children.len() => {}
        Some(Value::Array(_)) => {
            return Err(JuiMutationError::IndexOutOfBounds {
                path: children_path,
                index,
            });
        }
        Some(_) => {
            return Err(JuiMutationError::ExpectedArray {
                path: children_path,
            });
        }
    }
    Ok(())
}

fn adjust_path_after_removal(
    destination: &mut JuiPath,
    source_parent: &JuiPath,
    source_index: usize,
) {
    let children_path = source_parent.child_key("children");
    if !children_path.is_prefix_of(destination) {
        return;
    }
    let Some(JuiPathSegment::Index(destination_index)) = destination
        .segments
        .get(children_path.segments.len())
        .cloned()
    else {
        return;
    };
    if destination_index > source_index
        && let Some(segment) = destination.segments.get_mut(children_path.segments.len())
    {
        *segment = JuiPathSegment::Index(destination_index - 1);
    }
}

fn collect_elements<'a>(
    value: &'a Value,
    path: JuiPath,
    context: JuiElementContext,
    embedded: bool,
    elements: &mut Vec<JuiElement<'a>>,
) {
    let Some(object) = value.as_object() else {
        return;
    };
    if let Some(element) = JuiElement::new_with_context(path.clone(), value, context, embedded) {
        elements.push(element);
    }
    if let Some(Value::Array(children)) = object.get("children") {
        let child_context = if context.is_embedded() {
            context
        } else {
            JuiElementContext::Child
        };
        for (index, child) in children.iter().enumerate() {
            collect_elements(
                child,
                path.child_key("children").child_index(index),
                child_context,
                embedded,
                elements,
            );
        }
    }

    if let Some(Value::Array(entries)) = object.get("row_template") {
        for (index, entry) in entries.iter().enumerate() {
            let entry_path = path.child_key("row_template").child_index(index);
            let Some((element_path, element)) = (match entry {
                Value::Array(parts) => parts
                    .first()
                    .map(|value| (entry_path.child_index(0), value)),
                Value::Object(_) => Some((entry_path, entry)),
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => None,
            }) else {
                continue;
            };
            collect_elements(
                element,
                element_path,
                JuiElementContext::ListRowTemplate,
                true,
                elements,
            );
        }
    }

    if let Some(Value::Array(views)) = object.get("swap_views") {
        for (index, view) in views.iter().enumerate() {
            if view
                .as_object()
                .and_then(|view| view.get("type"))
                .and_then(Value::as_str)
                .is_none()
            {
                continue;
            }
            collect_elements(
                view,
                path.child_key("swap_views").child_index(index),
                JuiElementContext::ExternalSwapView,
                true,
                elements,
            );
        }
    }

    if object
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(is_swap_view_type)
        && let Some(view @ Value::Object(view_object)) = object.get("view")
        && view_object.get("type").and_then(Value::as_str).is_some()
    {
        collect_elements(
            view,
            path.child_key("view"),
            JuiElementContext::ExternalSwapView,
            true,
            elements,
        );
    }
}

fn value_as_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|number| i64::try_from(number).ok()))
}

fn value_as_f64(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_i64().map(|number| number as f64))
        .or_else(|| value.as_u64().map(|number| number as f64))
}

fn value_as_u8(value: &Value) -> Option<u8> {
    value
        .as_u64()
        .and_then(|number| u8::try_from(number).ok())
        .or_else(|| value.as_i64().and_then(|number| u8::try_from(number).ok()))
}

fn is_canonical_array_index(value: &str) -> bool {
    value == "0"
        || (!value.is_empty()
            && !value.starts_with('0')
            && value.bytes().all(|byte| byte.is_ascii_digit()))
}

struct UniqueValueSeed {
    path: JuiPath,
}

impl<'de> DeserializeSeed<'de> for UniqueValueSeed {
    type Value = Value;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(UniqueValueVisitor {
            path: self.path
        })
    }
}

struct UniqueValueVisitor {
    path: JuiPath,
}

impl<'de> Visitor<'de> for UniqueValueVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Number(Number::from(value)))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Number(Number::from(value)))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Number::from_f64(value)
            .map(Value::Number)
            .ok_or_else(|| E::custom("non-finite JSON number"))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::String(value.to_string()))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::String(value))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Null)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Null)
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        UniqueValueSeed {
            path: self.path
        }
        .deserialize(deserializer)
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some(value) = sequence.next_element_seed(UniqueValueSeed {
            path: self.path.child_index(values.len()),
        })? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut object = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if object.contains_key(&key) {
                return Err(de::Error::custom(format!(
                    "{DUPLICATE_KEY_MARKER}{}: {key}",
                    self.path
                )));
            }
            let value = map.next_value_seed(UniqueValueSeed {
                path: self.path.child_key(key.clone()),
            })?;
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }
}

fn map_json_parse_error(error: serde_json::Error) -> JuiError {
    let message = error.to_string();
    if let Some(rest) = message.strip_prefix(DUPLICATE_KEY_MARKER)
        && let Some((path, key)) = rest.rsplit_once(": ")
    {
        return JuiError::DuplicateKey {
            path: path.to_string(),
            key:  key.to_string(),
        };
    }
    JuiError::Json(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_keys_are_rejected() {
        let error = JuiFile::parse(br#"{"version":1,"version":1}"#)
            .err()
            .map(|value| value.to_string());
        assert!(error.is_some_and(|message| message.contains("duplicate JUI object key")));
    }

    #[test]
    fn nested_duplicate_keys_are_rejected() {
        let error = JuiFile::parse(br#"{"root":{"type":"col","type":"row"}}"#)
            .err()
            .map(|value| value.to_string());
        assert!(error.is_some_and(|message| message.contains("/root")));
    }

    #[test]
    fn untouched_source_bytes_are_reused() {
        let source = br#" { "version": 1, "root": {"type":"col"} }"#;
        let file = JuiFile::parse(source).unwrap_or_else(|error| panic!("parse: {error}"));
        let mut output = Vec::new();
        write_jui(&mut output, &file).unwrap_or_else(|error| panic!("write: {error}"));
        assert_eq!(output, source);
    }

    #[test]
    fn dirty_documents_use_pretty_json() {
        let mut file = JuiFile::from_value(serde_json::json!({
            "version": 1,
            "root": {"type": "col"}
        }));
        file.value_mut().as_object_mut().and_then(|object| {
            object.insert("title".to_string(), Value::String("Edited".to_string()))
        });
        let bytes = file
            .to_json_bytes()
            .unwrap_or_else(|error| panic!("serialize: {error}"));
        assert!(bytes.ends_with(b"\n"));
        assert!(String::from_utf8_lossy(&bytes).contains("\n  \"root\""));
    }

    #[test]
    fn native_window_constructor_owns_initial_schema() {
        let file = JuiFile::new_window();
        assert_eq!(file.value().get("version"), Some(&Value::from(1)));
        assert_eq!(
            file.value().pointer("/root/type"),
            Some(&Value::String("col".to_string()))
        );
        assert_eq!(
            file.value()
                .pointer("/root/children/1/children/1/children/0/children/1/children/1/id"),
            Some(&Value::String("welcome_label".to_string()))
        );
    }
}
