//! OpenDocument Text when the `odt` feature is off (Whizzle's web editor): the same API as `odt.rs`, refusing every
//! file, so callers build without `craft-odf`.

use wordcraft_doc::{Document, SectionProps};

pub const TEXT_MIME: &str = "application/vnd.oasis.opendocument.text";
pub const TEMPLATE_MIME: &str = "application/vnd.oasis.opendocument.text-template";

const OFF: &str = "OpenDocument Text files aren't supported here";

#[derive(Debug)]
pub enum CryptError {
    /// The password doesn't decrypt it. Never returned here; kept so callers match as with `odt.rs`.
    WrongPassword,
    Unsupported(String),
}

impl std::error::Error for CryptError {}

impl std::fmt::Display for CryptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CryptError::WrongPassword => f.write_str("wrong password"),
            CryptError::Unsupported(why) => f.write_str(why),
        }
    }
}

pub fn is_encrypted(_bytes: &[u8]) -> bool {
    false
}

pub fn decrypt(_bytes: &[u8], _password: &str) -> Result<Vec<u8>, CryptError> {
    Err(CryptError::Unsupported(OFF.into()))
}

pub fn encrypt(_bytes: &[u8], _password: &str) -> Result<Vec<u8>, CryptError> {
    Err(CryptError::Unsupported(OFF.into()))
}

pub fn import(_bytes: &[u8]) -> Result<Document, String> {
    Err(OFF.into())
}

pub fn import_on(_bytes: &[u8], _page: &SectionProps) -> Result<Document, String> {
    Err(OFF.into())
}

pub fn import_flat(_bytes: &[u8]) -> Result<Document, String> {
    Err(OFF.into())
}

pub fn import_flat_on(_bytes: &[u8], _page: &SectionProps) -> Result<Document, String> {
    Err(OFF.into())
}

pub fn export(_doc: &Document) -> Result<Vec<u8>, String> {
    Err(OFF.into())
}

pub fn export_template(_doc: &Document) -> Result<Vec<u8>, String> {
    Err(OFF.into())
}

pub fn export_flat(_doc: &Document) -> Result<Vec<u8>, String> {
    Err(OFF.into())
}
