//! Certificates with their private keys, through macOS. A key never leaves the Keychain.

use std::ffi::c_void;
use std::ptr::{NonNull, null_mut};

use objc2_core_foundation::{
    CFArray, CFBoolean, CFData, CFDate, CFDictionary, CFError, CFNumber, CFRetained, CFString, CFType, Type,
    kCFBooleanTrue,
};
use objc2_security::{
    CMSDecoder, CMSEncoder, CMSSignedAttributes, CMSSignerStatus, SecCertificate, SecCopyErrorMessageString,
    SecIdentity, SecItemAdd, SecItemCopyMatching, SecKey, SecPKCS12Import, SecPolicy, SecRandomCopyBytes, SecTrust,
    errSecAuthFailed, errSecPkcs12VerifyFailure, errSecSuccess, errSecUserCanceled, kCMSEncoderDigestAlgorithmSHA256,
    kSecAttrIsPermanent, kSecAttrKeySizeInBits, kSecAttrKeyType, kSecAttrKeyTypeRSA, kSecAttrLabel, kSecClass,
    kSecClassIdentity, kSecImportExportPassphrase, kSecImportItemIdentity,
    kSecKeyAlgorithmRSASignatureMessagePKCS1v15SHA256, kSecMatchLimit, kSecMatchLimitAll, kSecPrivateKeyAttrs,
    kSecRandomDefault, kSecReturnRef, kSecValueRef,
};

use crate::SignError;
use crate::certificate::{assemble, der_length, to_be_signed};

/// Seconds between 1970 and 2001, where macOS starts counting.
const EPOCH: f64 = 978_307_200.0;
const YEAR: i64 = 31_557_600;

/// A certificate that can sign, because its private key is available.
#[derive(Clone)]
pub struct Identity {
    pub name: String,
    /// When the certificate runs out, in Unix time.
    pub expires: Option<i64>,
    inner: CFRetained<SecIdentity>,
}

fn message(status: i32) -> SignError {
    if status == errSecUserCanceled {
        return SignError::Security("Signing was cancelled.".to_string());
    }
    let text = unsafe { SecCopyErrorMessageString(status, null_mut()) };
    SignError::Security(text.map_or_else(|| format!("macOS reported error {status}."), |t| t.to_string()))
}

fn ok(status: i32) -> Result<(), SignError> {
    if status == errSecSuccess { Ok(()) } else { Err(message(status)) }
}

/// Run a call that reports failure through a `CFError`.
fn or_error<T>(call: impl FnOnce(*mut *mut CFError) -> Option<T>) -> Result<T, SignError> {
    let mut error: *mut CFError = null_mut();
    call(&mut error).ok_or_else(|| {
        // SAFETY: On failure the callee hands over one retained error.
        let error = NonNull::new(error).map(|e| unsafe { CFRetained::from_raw(e) });
        SignError::Security(
            error.and_then(|e| e.description()).map_or_else(|| "macOS refused.".to_string(), |t| t.to_string()),
        )
    })
}

/// Run a call that hands back a retained object through a pointer.
fn out<T: Type>(call: impl FnOnce(NonNull<*const T>) -> i32) -> Result<Option<CFRetained<T>>, SignError> {
    let mut object: *const T = std::ptr::null();
    ok(call(NonNull::from(&mut object)))?;
    // SAFETY: "Copy" and "Create" functions return an object the caller owns.
    Ok(NonNull::new(object.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) }))
}

fn yes() -> &'static CFBoolean {
    unsafe { kCFBooleanTrue }.expect("a constant")
}

fn dictionary(entries: &[(&CFString, &CFType)]) -> CFRetained<CFDictionary<CFString, CFType>> {
    let (keys, values): (Vec<_>, Vec<_>) = entries.iter().copied().unzip();
    CFDictionary::from_slices(&keys, &values)
}

fn unix(date: &CFDate) -> i64 {
    (date.absolute_time() + EPOCH) as i64
}

impl Identity {
    fn new(inner: CFRetained<SecIdentity>) -> Result<Self, SignError> {
        let cert = out(|p| unsafe { inner.copy_certificate(p.cast()) })?.ok_or_else(|| message(-1))?;
        Ok(Self { name: certificate_name(&cert), expires: expiry(&cert), inner })
    }

    /// A signature over `content`, which is not included in it.
    pub(crate) fn sign(&self, content: &[u8]) -> Result<Vec<u8>, SignError> {
        let encoder: CFRetained<CMSEncoder> =
            out(|p| unsafe { CMSEncoder::create(p.cast()) })?.ok_or_else(|| message(-1))?;
        unsafe {
            ok(encoder.set_signer_algorithm(kCMSEncoderDigestAlgorithmSHA256))?;
            ok(encoder.add_signers(&self.inner))?;
            ok(encoder.set_has_detached_content(true))?;
            ok(encoder.add_signed_attributes(CMSSignedAttributes::AttrSigningTime))?;
            ok(encoder.update_content(NonNull::from(content).cast::<c_void>(), content.len()))?;
            let encoded: Option<CFRetained<CFData>> = out(|p| encoder.copy_encoded_content(p))?;
            Ok(encoded.ok_or_else(|| message(-1))?.to_vec())
        }
    }
}

fn certificate_name(cert: &SecCertificate) -> String {
    unsafe { cert.subject_summary() }.map_or_else(|| "Unnamed certificate".to_string(), |s| s.to_string())
}

fn expiry(cert: &SecCertificate) -> Option<i64> {
    // Added in macOS 15.
    let known = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"SecCertificateCopyNotValidAfterDate".as_ptr()) };
    if known.is_null() {
        return None;
    }
    // SAFETY: The symbol exists and has this signature.
    let copy: unsafe extern "C-unwind" fn(&SecCertificate) -> *mut CFDate = unsafe { std::mem::transmute(known) };
    let date = NonNull::new(unsafe { copy(cert) })?;
    // SAFETY: A "Copy" function returns an object the caller owns.
    let date = unsafe { CFRetained::from_raw(date) };
    Some(unix(&date))
}

/// The certificates in the Keychain that can sign.
pub fn keychain_identities() -> Vec<Identity> {
    let query = unsafe {
        dictionary(&[
            (kSecClass, kSecClassIdentity),
            (kSecMatchLimit, kSecMatchLimitAll),
            (kSecReturnRef, yes()),
        ])
    };
    let found = out(|p| unsafe { SecItemCopyMatching(query.as_opaque(), p.as_ptr()) }).ok().flatten();
    let Some(list) = found.and_then(|f| f.downcast::<CFArray>().ok()) else {
        return Vec::new();
    };
    // SAFETY: An identity query for references returns an array of identities.
    let list = unsafe { CFRetained::cast_unchecked::<CFArray<SecIdentity>>(list) };
    list.iter().filter_map(|i| Identity::new(i).ok()).collect()
}

/// Read a `.p12` or `.pfx` file. It is used until Oxie quits and is not added to the Keychain.
pub fn import_identity(file: &[u8], password: &str) -> Result<Identity, SignError> {
    let password = CFString::from_str(password);
    // Added in macOS 15. Before that the Keychain is the only place it can go.
    let memory_only = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"kSecImportToMemoryOnly".as_ptr()) };
    // SAFETY: If present, the symbol is a constant string.
    let memory_only = NonNull::new(memory_only.cast::<&'static CFString>()).map(|p| unsafe { *p.as_ref() });
    let mut options: Vec<(&CFString, &CFType)> = vec![(unsafe { kSecImportExportPassphrase }, &password)];
    if let Some(key) = memory_only {
        options.push((key, yes()));
    }
    let options = dictionary(&options);
    let data = CFData::from_bytes(file);
    let items: Option<CFRetained<CFArray>> =
        out(|p| unsafe { SecPKCS12Import(&data, options.as_opaque(), p) }).map_err(|e| match e {
            e if e.to_string() == message(errSecAuthFailed).to_string() => SignError::WrongPassword,
            e if e.to_string() == message(errSecPkcs12VerifyFailure).to_string() => SignError::WrongPassword,
            _ => SignError::Security("This file does not hold a certificate that Oxie can read.".to_string()),
        })?;
    let missing = || SignError::Security("This file holds no certificate with a private key.".to_string());
    let items = items.ok_or_else(missing)?;
    // SAFETY: The import returns an array of dictionaries with string keys.
    let items = unsafe { CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(items) };
    let identity = items.iter().find_map(|item| item.get(unsafe { kSecImportItemIdentity })).ok_or_else(missing)?;
    Identity::new(identity.downcast::<SecIdentity>().map_err(|_| missing())?)
}

fn self_signed(name: &str, now: i64, key_options: &[(&CFString, &CFType)])
-> Result<(CFRetained<SecCertificate>, CFRetained<SecKey>), SignError> {
    let bits = CFNumber::new_i32(2048);
    let private = dictionary(key_options);
    let options = unsafe {
        dictionary(&[
            (kSecAttrKeyType, kSecAttrKeyTypeRSA),
            (kSecAttrKeySizeInBits, &bits),
            (kSecPrivateKeyAttrs, &private),
        ])
    };
    let key = or_error(|e| unsafe { SecKey::new_random_key(options.as_opaque(), e) })?;
    let public = unsafe { key.public_key() }.ok_or_else(|| message(-1))?;
    let public = or_error(|e| unsafe { public.external_representation(e) })?.to_vec();
    let mut serial = [0_u8; 16];
    if unsafe { SecRandomCopyBytes(kSecRandomDefault, serial.len(), NonNull::from(&mut serial).cast()) } != 0 {
        return Err(message(-1));
    }
    // A day of slack for clocks that run behind.
    let body = to_be_signed(name, serial, &public, now - 86_400, now + 5 * YEAR);
    let signature = or_error(|e| unsafe {
        key.signature(kSecKeyAlgorithmRSASignatureMessagePKCS1v15SHA256, &CFData::from_bytes(&body), e)
    })?;
    let der = CFData::from_bytes(&assemble(body, &signature.to_vec()));
    let cert = unsafe { SecCertificate::with_data(None, &der) }.ok_or_else(|| message(-1))?;
    Ok((cert, key))
}

/// Make a certificate in the user's own name and keep it in their Keychain.
pub fn create_identity(name: &str, now: i64) -> Result<Identity, SignError> {
    let label = CFString::from_str(&format!("{name} (Oxie signing)"));
    let keep: [(&CFString, &CFType); 2] = unsafe { [(kSecAttrIsPermanent, yes()), (kSecAttrLabel, &label)] };
    let (cert, _key) = self_signed(name, now, &keep)?;
    let item = unsafe { dictionary(&[(kSecValueRef, &cert), (kSecAttrLabel, &label)]) };
    ok(unsafe { SecItemAdd(item.as_opaque(), null_mut()) })?;
    let identity = out(|p| unsafe { SecIdentity::create_with_certificate(None, &cert, p.cast()) })?;
    Identity::new(identity.ok_or_else(|| message(-1))?)
}

/// As `create_identity`, but nothing is stored.
#[cfg(test)]
pub(crate) fn temporary_identity(name: &str, now: i64) -> Identity {
    let no = unsafe { objc2_core_foundation::kCFBooleanFalse }.expect("a constant");
    let keep: [(&CFString, &CFType); 1] = unsafe { [(kSecAttrIsPermanent, no)] };
    let (cert, key) = self_signed(name, now, &keep).unwrap();
    Identity::new(unsafe { SecIdentity::new(None, &cert, &key) }.unwrap()).unwrap()
}

pub(crate) enum SignerCheck {
    Match { signer: String, trusted: bool, signed_at: Option<i64> },
    Mismatch { signer: Option<String> },
    Unreadable,
}

/// Check a signature against the bytes it is meant to cover. Nothing is looked up online.
pub(crate) fn check(signature: &[u8], content: &[u8]) -> SignerCheck {
    try_check(signature, content).unwrap_or(SignerCheck::Unreadable)
}

fn try_check(signature: &[u8], content: &[u8]) -> Result<SignerCheck, SignError> {
    // Zeros follow the signature to fill the room kept for it.
    let signature = der_length(signature).and_then(|n| signature.get(..n)).unwrap_or(signature);
    if signature.is_empty() {
        return Ok(SignerCheck::Unreadable);
    }
    let decoder: CFRetained<CMSDecoder> = out(|p| unsafe { CMSDecoder::create(p.cast()) })?.ok_or_else(|| message(-1))?;
    unsafe {
        ok(decoder.update_message(NonNull::from(signature).cast(), signature.len()))?;
        ok(decoder.finalize_message())?;
        ok(decoder.set_detached_content(&CFData::from_bytes(content)))?;
    }
    let policy = unsafe { SecPolicy::new_basic_x509() };
    let mut status = CMSSignerStatus::Unsigned;
    let mut trust: *mut SecTrust = null_mut();
    ok(unsafe { decoder.copy_signer_status(0, &policy, false, &mut status, &mut trust, null_mut()) })?;
    // SAFETY: The trust object, if there is one, is ours to release.
    let trust = NonNull::new(trust).map(|t| unsafe { CFRetained::from_raw(t) });
    let cert = out(|p| unsafe { decoder.copy_signer_cert(0, p.cast()) }).ok().flatten();
    let signer = cert.map(|c| certificate_name(&c));
    match status {
        CMSSignerStatus::Valid => {}
        CMSSignerStatus::InvalidSignature => return Ok(SignerCheck::Mismatch { signer }),
        _ => return Ok(SignerCheck::Unreadable),
    }
    let mut time = 0.0;
    let timed = unsafe { decoder.copy_signer_signing_time(0, NonNull::from(&mut time)) } == errSecSuccess;
    let trusted = trust.is_some_and(|t| unsafe {
        t.set_network_fetch_allowed(false);
        if timed && let Some(date) = CFDate::new(None, time) {
            t.set_verify_date(&date);
        }
        t.evaluate_with_error(null_mut())
    });
    Ok(SignerCheck::Match {
        signer: signer.unwrap_or_default(),
        trusted,
        signed_at: timed.then_some((time + EPOCH) as i64),
    })
}
