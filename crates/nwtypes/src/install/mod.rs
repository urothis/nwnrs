#![forbid(unsafe_code)]
#![doc = include_str!("README.md")]

mod builder;
mod credentials;
mod discovery;
mod keyload;
pub mod test_support;
mod types;

pub use builder::*;
pub use credentials::*;
pub use discovery::*;
pub use types::*;

/// Common imports for this module.
pub mod prelude {
    pub use crate::install::{
        CDKEY_FILE_NAME, CredentialError, CredentialOrigin, DEFAULT_KEYFILES, GFF_EXTENSIONS,
        InstallCredential, InstallCredentials, InstallError, InstallResult, LEGACY_CDKEY_FILE_NAME,
        TEST_CDKEY_ENV, TEST_CDKEY_FILE_ENV, find_nwnrs_root, find_nwserver, find_user_root,
        load_from_path, load_from_user_root, load_test_credentials_from_environment,
        new_default_resman, resolve_language_root,
    };
}
