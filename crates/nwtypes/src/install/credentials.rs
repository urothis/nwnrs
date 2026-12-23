//! Explicit NWN CD-key credential loading.
//!
//! The install crate does not discover credentials as part of normal install
//! discovery. A caller must opt in by providing a concrete file path, user
//! root, or one of the NWServer-harness environment variables below. Credential
//! values are kept in memory only and their [`Debug`] and [`Display`]
//! implementations never include key material.

use std::{
    env, fmt, fs,
    io::{self, Read as _},
    path::{Path, PathBuf},
};

/// The current Neverwinter Nights: Enhanced Edition key-file name.
pub const CDKEY_FILE_NAME: &str = "cdkey.ini";

/// The legacy Neverwinter Nights key-file name accepted by older installs.
pub const LEGACY_CDKEY_FILE_NAME: &str = "nwncdkey.ini";

/// Explicit NWServer-harness override containing one CD key value.
pub const TEST_CDKEY_ENV: &str = "NWNRS_NWSERVER_CDKEY";

/// Explicit NWServer-harness override containing a path to a CD-key file.
pub const TEST_CDKEY_FILE_ENV: &str = "NWNRS_NWSERVER_CDKEY_FILE";

const MAX_CREDENTIAL_SOURCE_BYTES: u64 = 64 * 1024;
const KEY_LENGTH: usize = 41;
const KEY_DASHES: &[usize] = &[5, 11, 17, 23, 29, 35];
const KEY_ALPHABET: &[u8] = b"UANPXTFWCQ9DVLE3GYJHK74R6M";

/// Where an explicitly loaded credential came from.
///
/// This type intentionally describes only source metadata. It never stores the
/// key value, which keeps source diagnostics safe to retain in reports.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CredentialOrigin {
    /// A value supplied through one of the explicit environment variables.
    Environment(&'static str),
    /// A value read from an INI file, with its one-based source line.
    File {
        /// The path supplied by the caller.
        path: PathBuf,
        /// The one-based line containing the key, or zero for a source-level
        /// error before a particular line was selected.
        line: usize,
    },
}

impl fmt::Display for CredentialOrigin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Environment(variable) => write!(formatter, "environment variable {variable}"),
            Self::File {
                path,
                line: 0,
            } => write!(formatter, "file {}", path.display()),
            Self::File {
                path,
                line,
            } => {
                write!(formatter, "file {} (line {line})", path.display())
            }
        }
    }
}

/// Errors produced while loading an explicit credential source.
///
/// Error details identify only a source, path, or validation rule. In
/// particular, malformed values are never copied into an error message.
pub enum CredentialError {
    /// Reading a source failed.
    Io {
        /// The source path being read.
        path:   PathBuf,
        /// The underlying operating-system error.
        source: io::Error,
    },
    /// The requested source does not exist.
    NotFound {
        /// The missing path.
        path: PathBuf,
    },
    /// The source exists but is not a regular file.
    NotAFile {
        /// The source path.
        path: PathBuf,
    },
    /// The source exceeds the bounded parser input size.
    TooLarge {
        /// The source path.
        path:    PathBuf,
        /// The maximum accepted byte length.
        maximum: u64,
    },
    /// A source contained a malformed key value.
    Invalid {
        /// Source metadata for the malformed value.
        origin: CredentialOrigin,
        /// A stable rule name; this never contains input bytes.
        reason: &'static str,
    },
    /// A source contained no recognizable key entries.
    NoCredentials {
        /// The source path.
        path: PathBuf,
    },
    /// Both explicit environment overrides were supplied.
    AmbiguousEnvironment,
}

impl fmt::Debug for CredentialError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                path,
                source,
            } => formatter
                .debug_struct("CredentialError::Io")
                .field("path", path)
                .field("kind", &source.kind())
                .finish(),
            Self::NotFound {
                path,
            } => formatter
                .debug_struct("CredentialError::NotFound")
                .field("path", path)
                .finish(),
            Self::NotAFile {
                path,
            } => formatter
                .debug_struct("CredentialError::NotAFile")
                .field("path", path)
                .finish(),
            Self::TooLarge {
                path,
                maximum,
            } => formatter
                .debug_struct("CredentialError::TooLarge")
                .field("path", path)
                .field("maximum", maximum)
                .finish(),
            Self::Invalid {
                origin,
                reason,
            } => formatter
                .debug_struct("CredentialError::Invalid")
                .field("origin", origin)
                .field("reason", reason)
                .finish(),
            Self::NoCredentials {
                path,
            } => formatter
                .debug_struct("CredentialError::NoCredentials")
                .field("path", path)
                .finish(),
            Self::AmbiguousEnvironment => {
                formatter.write_str("CredentialError::AmbiguousEnvironment")
            }
        }
    }
}

impl fmt::Display for CredentialError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                path,
                source,
            } => {
                write!(
                    formatter,
                    "read credential source {}: {source}",
                    path.display()
                )
            }
            Self::NotFound {
                path,
            } => {
                write!(
                    formatter,
                    "credential source does not exist: {}",
                    path.display()
                )
            }
            Self::NotAFile {
                path,
            } => {
                write!(
                    formatter,
                    "credential source is not a regular file: {}",
                    path.display()
                )
            }
            Self::TooLarge {
                path,
                maximum,
            } => write!(
                formatter,
                "credential source {} exceeds the {maximum}-byte limit",
                path.display()
            ),
            Self::Invalid {
                origin,
                reason,
            } => {
                write!(formatter, "invalid credential in {origin}: {reason}")
            }
            Self::NoCredentials {
                path,
            } => write!(
                formatter,
                "credential source contains no NWN key entries: {}",
                path.display()
            ),
            Self::AmbiguousEnvironment => write!(
                formatter,
                "set only one of {TEST_CDKEY_ENV} and {TEST_CDKEY_FILE_ENV}"
            ),
        }
    }
}

impl std::error::Error for CredentialError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io {
                source, ..
            } => Some(source),
            Self::NotFound {
                ..
            }
            | Self::NotAFile {
                ..
            }
            | Self::TooLarge {
                ..
            }
            | Self::Invalid {
                ..
            }
            | Self::NoCredentials {
                ..
            }
            | Self::AmbiguousEnvironment => None,
        }
    }
}

/// Validated, memory-only NWN CD-key value.
pub struct InstallCredential {
    value:  Vec<u8>,
    origin: CredentialOrigin,
}

impl InstallCredential {
    fn new(value: &str, origin: CredentialOrigin) -> Result<Self, CredentialError> {
        validate_key(value, &origin)?;
        Ok(Self {
            value: value.as_bytes().to_vec(),
            origin,
        })
    }

    /// Return the key as bytes for a parser that accepts UTF-8 text.
    pub fn as_bytes(&self) -> &[u8] {
        &self.value
    }

    /// Return the validated key text.
    ///
    /// The loader accepts only the ASCII NWN key alphabet, so this conversion
    /// is expected to succeed. The error path remains source-only in case a
    /// future format change violates that invariant.
    pub fn as_str(&self) -> Result<&str, CredentialError> {
        std::str::from_utf8(&self.value).map_err(|_error| CredentialError::Invalid {
            origin: self.origin.clone(),
            reason: "credential is not valid UTF-8",
        })
    }

    /// Return source metadata without exposing the key value.
    pub fn origin(&self) -> &CredentialOrigin {
        &self.origin
    }
}

impl Clone for InstallCredential {
    fn clone(&self) -> Self {
        Self {
            value:  self.value.clone(),
            origin: self.origin.clone(),
        }
    }
}

impl fmt::Debug for InstallCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InstallCredential")
            .field("value", &"<redacted>")
            .field("origin", &self.origin)
            .finish()
    }
}

impl Drop for InstallCredential {
    fn drop(&mut self) {
        self.value.fill(0);
    }
}

/// A bounded collection of credentials loaded from one explicit source.
pub struct InstallCredentials {
    entries: Vec<InstallCredential>,
}

impl InstallCredentials {
    /// Return the number of credentials in this source.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return whether the source contained no credentials.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Return one credential by source order.
    pub fn get(&self, index: usize) -> Option<&InstallCredential> {
        self.entries.get(index)
    }

    /// Iterate over credentials in source order.
    pub fn iter(&self) -> impl Iterator<Item = &InstallCredential> {
        self.entries.iter()
    }
}

impl fmt::Debug for InstallCredentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InstallCredentials")
            .field("count", &self.entries.len())
            .field(
                "origins",
                &self
                    .entries
                    .iter()
                    .map(InstallCredential::origin)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl IntoIterator for InstallCredentials {
    type IntoIter = std::vec::IntoIter<InstallCredential>;
    type Item = InstallCredential;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

/// Read the current or legacy key file under an explicitly selected NWN user
/// root.
///
/// This function never calls [`super::find_user_root`]. That separation is
/// intentional: callers that are authorized to use a local key may discover a
/// root first and then pass it here, while test harness startup does not read a
/// developer's personal key by accident.
pub fn load_from_user_root(root: impl AsRef<Path>) -> Result<InstallCredentials, CredentialError> {
    let root = root.as_ref();
    let current = root.join(CDKEY_FILE_NAME);
    if current.is_file() {
        return load_from_path(current);
    }

    let legacy = root.join(LEGACY_CDKEY_FILE_NAME);
    if legacy.is_file() {
        return load_from_path(legacy);
    }

    Err(CredentialError::NotFound {
        path: current
    })
}

/// Read an explicitly selected NWN key file.
pub fn load_from_path(path: impl AsRef<Path>) -> Result<InstallCredentials, CredentialError> {
    let path = path.as_ref();
    let metadata = fs::metadata(path).map_err(|source| {
        if source.kind() == io::ErrorKind::NotFound {
            CredentialError::NotFound {
                path: path.to_path_buf(),
            }
        } else {
            CredentialError::Io {
                path: path.to_path_buf(),
                source,
            }
        }
    })?;
    if !metadata.is_file() {
        return Err(CredentialError::NotAFile {
            path: path.to_path_buf(),
        });
    }
    if metadata.len() > MAX_CREDENTIAL_SOURCE_BYTES {
        return Err(CredentialError::TooLarge {
            path:    path.to_path_buf(),
            maximum: MAX_CREDENTIAL_SOURCE_BYTES,
        });
    }
    let mut source = fs::File::open(path).map_err(|source| CredentialError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut bytes = Vec::new();
    source
        .by_ref()
        .take(MAX_CREDENTIAL_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| CredentialError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.len() as u64 > MAX_CREDENTIAL_SOURCE_BYTES {
        return Err(CredentialError::TooLarge {
            path:    path.to_path_buf(),
            maximum: MAX_CREDENTIAL_SOURCE_BYTES,
        });
    }
    let text = std::str::from_utf8(&bytes).map_err(|_error| CredentialError::Invalid {
        origin: CredentialOrigin::File {
            path: path.to_path_buf(),
            line: 0,
        },
        reason: "source is not valid UTF-8",
    })?;
    parse_key_file(text, path)
}

/// Loads optional NWServer test credentials. Without an override, the caller
/// can use [`load_from_user_root`]. A file override must be absolute. Select
/// among multiple `YourKey` entries with [`InstallCredentials::get`].
pub fn load_test_credentials_from_environment()
-> Result<Option<InstallCredentials>, CredentialError> {
    let value = env::var_os(TEST_CDKEY_ENV);
    let file = env::var_os(TEST_CDKEY_FILE_ENV);
    let value = value
        .as_deref()
        .map(|value| {
            value.to_str().ok_or(CredentialError::Invalid {
                origin: CredentialOrigin::Environment(TEST_CDKEY_ENV),
                reason: "value is not valid UTF-8",
            })
        })
        .transpose()?;
    let file = file.as_deref().map(|value| Path::new(value).to_path_buf());
    if file.as_ref().is_some_and(|path| !path.is_absolute()) {
        return Err(CredentialError::Invalid {
            origin: CredentialOrigin::Environment(TEST_CDKEY_FILE_ENV),
            reason: "path must be absolute",
        });
    }
    load_test_credentials_from_values(value, file.as_deref())
}

fn load_test_credentials_from_values(
    value: Option<&str>,
    file: Option<&Path>,
) -> Result<Option<InstallCredentials>, CredentialError> {
    match (value, file) {
        (Some(_), Some(_)) => Err(CredentialError::AmbiguousEnvironment),
        (Some(value), None) => {
            if value.trim().is_empty() {
                return Err(CredentialError::Invalid {
                    origin: CredentialOrigin::Environment(TEST_CDKEY_ENV),
                    reason: "value is empty",
                });
            }
            let value = value.trim();
            let credential =
                InstallCredential::new(value, CredentialOrigin::Environment(TEST_CDKEY_ENV))?;
            Ok(Some(InstallCredentials {
                entries: vec![credential],
            }))
        }
        (None, Some(path)) => load_from_path(path).map(Some),
        (None, None) => Ok(None),
    }
}

fn parse_key_file(text: &str, path: &Path) -> Result<InstallCredentials, CredentialError> {
    let mut entries = Vec::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line_number = index + 1;
        let line = raw_line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }

        if let Some((name, value)) = line.split_once('=') {
            if !is_key_name(name.trim()) {
                continue;
            }
            let value = clean_value(value);
            let origin = CredentialOrigin::File {
                path: path.to_path_buf(),
                line: line_number,
            };
            entries.push(InstallCredential::new(value, origin)?);
            continue;
        }

        let value = clean_value(line);
        if looks_like_key(value) {
            let origin = CredentialOrigin::File {
                path: path.to_path_buf(),
                line: line_number,
            };
            entries.push(InstallCredential::new(value, origin)?);
        }
    }

    if entries.is_empty() {
        return Err(CredentialError::NoCredentials {
            path: path.to_path_buf(),
        });
    }
    Ok(InstallCredentials {
        entries,
    })
}

fn is_key_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "yourkey"
        || name.strip_prefix("yourkey").is_some_and(|suffix| {
            !suffix.is_empty() && suffix.chars().all(|character| character.is_ascii_digit())
        })
}

fn clean_value(value: &str) -> &str {
    let value = value.trim();
    let value = value
        .split_once(';')
        .map_or(value, |(value, _)| value.trim_end());
    let value = value
        .split_once('#')
        .map_or(value, |(value, _)| value.trim_end());
    value.trim_matches(|character| character == '"' || character == '\'')
}

fn looks_like_key(value: &str) -> bool {
    value.len() == KEY_LENGTH && value.as_bytes().get(5) == Some(&b'-')
}

fn validate_key(value: &str, origin: &CredentialOrigin) -> Result<(), CredentialError> {
    if value.len() != KEY_LENGTH {
        return Err(CredentialError::Invalid {
            origin: origin.clone(),
            reason: "expected a 41-character dashed key",
        });
    }
    let bytes = value.as_bytes();
    if KEY_DASHES
        .iter()
        .any(|&position| bytes.get(position) != Some(&b'-'))
    {
        return Err(CredentialError::Invalid {
            origin: origin.clone(),
            reason: "expected dashes in the NWN key layout",
        });
    }
    if bytes
        .iter()
        .enumerate()
        .any(|(index, &byte)| !KEY_DASHES.contains(&index) && !KEY_ALPHABET.contains(&byte))
    {
        return Err(CredentialError::Invalid {
            origin: origin.clone(),
            reason: "contains a character outside the NWN key alphabet",
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::*;

    const FIRST_KEY: &str = "UANPX-UANPX-UANPX-UANPX-UANPX-UANPX-UANPX";
    const SECOND_KEY: &str = "TFWCQ-TFWCQ-TFWCQ-TFWCQ-TFWCQ-TFWCQ-TFWCQ";

    fn temporary_path(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        std::env::temp_dir().join(format!("nwnrs-credentials-{label}-{nanos}"))
    }

    fn remove(path: &Path) {
        let _ = fs::remove_dir_all(path);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn parses_current_ini_and_keeps_multiple_credentials() {
        let root = temporary_path("current");
        assert!(fs::create_dir_all(&root).is_ok());
        let path = root.join(CDKEY_FILE_NAME);
        let contents = format!("[NWN1]\nYourKey={FIRST_KEY}\nYourKey2={SECOND_KEY}\n");
        assert!(fs::write(&path, contents).is_ok());

        let result = load_from_path(&path);
        assert!(result.is_ok(), "credential file should parse");
        let Some(credentials) = result.ok() else {
            remove(&root);
            return;
        };
        assert_eq!(credentials.len(), 2);
        assert_eq!(
            credentials.get(0).and_then(|value| value.as_str().ok()),
            Some(FIRST_KEY)
        );
        assert_eq!(
            credentials.get(1).and_then(|value| value.as_str().ok()),
            Some(SECOND_KEY)
        );
        let debug = format!("{credentials:?}");
        assert!(debug.contains("redacted") || !debug.contains(FIRST_KEY));
        assert!(!debug.contains(FIRST_KEY));
        assert!(!debug.contains(SECOND_KEY));
        remove(&root);
    }

    #[test]
    fn user_root_prefers_current_file_and_accepts_legacy_name() {
        let root = temporary_path("root");
        assert!(fs::create_dir_all(&root).is_ok());
        let legacy = root.join(LEGACY_CDKEY_FILE_NAME);
        assert!(fs::write(&legacy, format!("YourKey={FIRST_KEY}\n")).is_ok());
        let legacy_credentials = load_from_user_root(&root)
            .unwrap_or_else(|error| panic!("legacy credential should load: {error}"));
        assert_eq!(legacy_credentials.len(), 1);

        let current = root.join(CDKEY_FILE_NAME);
        assert!(fs::write(&current, format!("YourKey={SECOND_KEY}\n")).is_ok());
        let current_credentials = load_from_user_root(&root)
            .unwrap_or_else(|error| panic!("current credential should load: {error}"));
        assert_eq!(
            current_credentials
                .get(0)
                .and_then(|credential| credential.as_str().ok()),
            Some(SECOND_KEY)
        );
        remove(&root);
    }

    #[test]
    fn explicit_environment_values_are_optional_and_ambiguous_is_rejected() {
        assert!(matches!(
            load_test_credentials_from_values(None, None),
            Ok(None)
        ));
        assert_eq!(
            load_test_credentials_from_values(Some(FIRST_KEY), None)
                .ok()
                .flatten()
                .and_then(|value| {
                    value
                        .get(0)
                        .and_then(|credential| credential.as_str().ok())
                        .map(str::to_owned)
                }),
            Some(FIRST_KEY.to_owned())
        );
        assert!(matches!(
            load_test_credentials_from_values(Some(FIRST_KEY), Some(Path::new("/tmp/key"))),
            Err(CredentialError::AmbiguousEnvironment)
        ));
    }

    #[test]
    fn malformed_value_is_rejected_without_echoing_secret() {
        let secret = "UANPX-not-a-key";
        let error = load_test_credentials_from_values(Some(secret), None)
            .err()
            .map_or_else(|| "missing error".to_owned(), |error| error.to_string());
        assert!(!error.contains(secret));
        assert!(error.contains(TEST_CDKEY_ENV));
    }

    #[test]
    fn missing_and_non_file_sources_are_explicit() {
        let missing = temporary_path("missing");
        assert!(matches!(
            load_from_path(&missing),
            Err(CredentialError::NotFound { .. })
        ));
        let directory = temporary_path("directory");
        assert!(fs::create_dir_all(&directory).is_ok());
        assert!(matches!(
            load_from_path(&directory),
            Err(CredentialError::NotAFile { .. })
        ));
        remove(&directory);
    }
}
