//! Certificate signatures: the kind that shows who signed a PDF and whether it was changed since.
//!
//! Signing only ever appends to the file, so signatures already in it stay valid. The
//! cryptography and the keys are left to macOS and its Keychain.

mod certificate;
mod identity;
mod pdf;

pub use identity::{Identity, create_identity, import_identity, keychain_identities};
pub use pdf::{Appearance, SignRequest, empty_signature_field, has_signatures};

use identity::SignerCheck;

#[derive(Debug, thiserror::Error)]
pub enum SignError {
    #[error("This PDF is protected with a password, so it can't be signed with a certificate.")]
    Encrypted,
    #[error("The person who signed this PDF locked it, so no more signatures can be added.")]
    Locked,
    #[error("This PDF is damaged and can't be signed. Try File › Save As first, then sign the copy.")]
    Damaged,
    #[error("The password for this certificate file is not correct.")]
    WrongPassword,
    #[error("{0}")]
    Pdf(String),
    /// A macOS error, already in words.
    #[error("{0}")]
    Security(String),
}

/// Whether what was signed is still what the file contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integrity {
    Intact,
    /// The signed version is intact, and something was appended after it.
    AddedTo,
    Changed,
    /// A kind of signature that can't be checked here.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureReport {
    pub signer: String,
    pub integrity: Integrity,
    /// Whether macOS trusts the certificate, so that the name is confirmed by someone else.
    pub trusted: bool,
    /// When it was signed, in Unix time, by the signer's own clock.
    pub signed_at: Option<i64>,
    pub reason: String,
    pub location: String,
    /// The signer allowed no changes.
    pub locks: bool,
}

/// Sign `file`, returning the signed file.
pub fn sign(file: &[u8], request: &SignRequest, identity: &Identity) -> Result<Vec<u8>, SignError> {
    let prepared = pdf::prepare(file, request)?;
    let signature = identity.sign(&prepared.signed_content())?;
    prepared.finish(&signature)
}

/// Check every signature in `file`, oldest first.
pub fn check(file: &[u8]) -> Result<Vec<SignatureReport>, SignError> {
    let found = pdf::signatures(file)?;
    Ok(found
        .into_iter()
        .map(|s| {
            let mut report = SignatureReport {
                signer: s.name,
                integrity: Integrity::Unknown,
                trusted: false,
                signed_at: None,
                reason: s.reason,
                location: s.location,
                locks: s.locks,
            };
            if !s.supported {
                return report;
            }
            let Some(content) = s.content else {
                report.integrity = Integrity::Changed;
                return report;
            };
            match identity::check(&s.signature, &content) {
                SignerCheck::Unreadable => {}
                SignerCheck::Mismatch { signer } => {
                    report.integrity = Integrity::Changed;
                    report.signer = signer.unwrap_or(report.signer);
                }
                SignerCheck::Match { signer, trusted, signed_at } => {
                    report.integrity = if s.added_to { Integrity::AddedTo } else { Integrity::Intact };
                    // The name in the certificate, not the one the file claims.
                    report.signer = signer;
                    report.trusted = trusted;
                    report.signed_at = signed_at;
                }
            }
            report
        })
        .collect())
}

#[cfg(test)]
mod tests;
