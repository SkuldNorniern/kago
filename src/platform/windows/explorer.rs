//! the top-level Explorer entry of Windows 11: the trust a self-signed
//! publisher needs on this machine, and the sparse package that carries
//! the entry, registered with the install folder as its external location.

use std::ffi::c_void;
use std::path::Path;

use windows::ApplicationModel::Package;
use windows::Foundation::Uri;
use windows::Management::Deployment::{AddPackageOptions, PackageManager};
use windows::Win32::Security::Cryptography::{
    CERT_CONTEXT, CERT_FIND_SHA1_HASH, CERT_QUERY_ENCODING_TYPE, CERT_SHA1_HASH_PROP_ID,
    CERT_STORE_ADD_REPLACE_EXISTING, CERT_STORE_OPEN_EXISTING_FLAG, CERT_STORE_PROV_SYSTEM_W,
    CERT_SYSTEM_STORE_LOCAL_MACHINE, CRYPT_INTEGER_BLOB, CertAddEncodedCertificateToStore,
    CertCloseStore, CertDeleteCertificateFromStore, CertFindCertificateInStore,
    CertFreeCertificateContext, CertGetCertificateContextProperty, CertOpenStore, HCERTSTORE,
    X509_ASN_ENCODING,
};
use windows::core::HSTRING;

/// the machine's store of publishers Windows takes sparse packages from.
const STORE: &str = "TrustedPeople";

/// a certificate context, freed on drop.
struct Certificate(*mut CERT_CONTEXT);

impl Drop for Certificate {
    fn drop(&mut self) {
        // SAFETY: the context came from the store and is freed once.
        unsafe {
            let _ = CertFreeCertificateContext(Some(self.0));
        }
    }
}

/// the local machine's trusted-people store, closed on drop.
struct Store(HCERTSTORE);

impl Drop for Store {
    fn drop(&mut self) {
        // SAFETY: the store came from CertOpenStore and is closed once.
        unsafe {
            let _ = CertCloseStore(Some(self.0), 0);
        }
    }
}

/// opens the machine's trusted-people store; `write` asks for changes,
/// which need administrator rights.
fn open(write: bool) -> Result<Store, String> {
    let name = HSTRING::from(STORE);
    let flags = CERT_SYSTEM_STORE_LOCAL_MACHINE
        | if write {
            0
        } else {
            CERT_STORE_OPEN_EXISTING_FLAG.0 | 0x8000
        };
    // SAFETY: the name lives across the call; the provider is the system
    // store kind, which takes a wide name as its parameter.
    let store = unsafe {
        CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W,
            CERT_QUERY_ENCODING_TYPE::default(),
            None,
            windows::Win32::Security::Cryptography::CERT_OPEN_STORE_FLAGS(flags),
            Some(name.as_ptr().cast::<c_void>()),
        )
    }
    .map_err(|e| format!("cannot open the trusted publishers of this machine: {e}"))?;
    Ok(Store(store))
}

/// the certificate with SHA-1 `thumbprint` in `store`, when there is one.
fn find(store: &Store, thumbprint: &[u8; 20]) -> Option<Certificate> {
    let blob = CRYPT_INTEGER_BLOB {
        cbData: 20,
        pbData: thumbprint.as_ptr().cast_mut(),
    };
    // SAFETY: the blob points at `thumbprint`, alive across the call.
    let found = unsafe {
        CertFindCertificateInStore(
            store.0,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_SHA1_HASH,
            Some((&raw const blob).cast()),
            None,
        )
    };
    (!found.is_null()).then_some(Certificate(found))
}

/// a thumbprint like `1a2b...` (40 hex digits) as its 20 bytes.
///
/// # Errors
///
/// when it is not 40 hex digits.
pub fn thumbprint_bytes(text: &str) -> Result<[u8; 20], String> {
    let text = text.trim();
    if text.len() != 40 || !text.is_ascii() {
        return Err(format!("`{text}` is not a SHA-1 thumbprint"));
    }
    let mut out = [0u8; 20];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
            .map_err(|_| format!("`{text}` is not a SHA-1 thumbprint"))?;
    }
    Ok(out)
}

/// whether the machine already trusts the certificate `thumbprint`.
///
/// # Errors
///
/// when the store cannot be read.
pub fn trusted(thumbprint: &str) -> Result<bool, String> {
    let bytes = thumbprint_bytes(thumbprint)?;
    let store = open(false)?;
    Ok(find(&store, &bytes).is_some())
}

/// adds the DER certificate at `file` to the machine's trusted publishers,
/// needing administrator rights, and checks it is the one with SHA-1
/// `thumbprint`; a certificate that is not is taken back out.
///
/// # Errors
///
/// without administrator rights, when the file is not a certificate, or
/// when its thumbprint differs.
pub fn trust(file: &Path, thumbprint: &str) -> Result<(), String> {
    let expected = thumbprint_bytes(thumbprint)?;
    let der = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let store = open(true)?;
    let mut added: *mut CERT_CONTEXT = std::ptr::null_mut();
    // SAFETY: the bytes live across the call; the added context is freed below.
    unsafe {
        CertAddEncodedCertificateToStore(
            Some(store.0),
            X509_ASN_ENCODING,
            &der,
            CERT_STORE_ADD_REPLACE_EXISTING,
            Some(&raw mut added),
        )
    }
    .map_err(|e| format!("cannot trust {}: {e}", file.display()))?;
    let added = Certificate(added);
    let mut hash = [0u8; 20];
    let mut size = 20u32;
    // SAFETY: `hash` holds 20 bytes; the context is valid.
    let read = unsafe {
        CertGetCertificateContextProperty(
            added.0,
            CERT_SHA1_HASH_PROP_ID,
            Some(hash.as_mut_ptr().cast()),
            &raw mut size,
        )
    };
    if read.is_err() || hash != expected {
        let raw = added.0;
        std::mem::forget(added);
        // SAFETY: the context is the one just added; deleting frees it.
        let _ = unsafe { CertDeleteCertificateFromStore(raw) };
        return Err(format!(
            "{} is not the certificate {thumbprint}; it was not trusted",
            file.display()
        ));
    }
    Ok(())
}

/// takes the certificate `thumbprint` out of the machine's trusted
/// publishers. gone already is fine.
///
/// # Errors
///
/// without administrator rights.
pub fn untrust(thumbprint: &str) -> Result<(), String> {
    let bytes = thumbprint_bytes(thumbprint)?;
    let store = open(true)?;
    if let Some(found) = find(&store, &bytes) {
        let raw = found.0;
        std::mem::forget(found);
        // SAFETY: the context came from find; deleting it frees it.
        unsafe { CertDeleteCertificateFromStore(raw) }
            .map_err(|e| format!("cannot remove the trusted publisher {thumbprint}: {e}"))?;
    }
    Ok(())
}

/// the file URI of `path`, with the characters a URI cannot carry escaped.
fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let escaped: String = text
        .chars()
        .map(|c| match c {
            ' ' => "%20".to_owned(),
            '%' => "%25".to_owned(),
            '#' => "%23".to_owned(),
            c => c.to_string(),
        })
        .collect();
    format!("file:///{escaped}")
}

fn uri(text: &str) -> Result<Uri, String> {
    Uri::CreateUri(&HSTRING::from(text)).map_err(|e| format!("bad uri {text}: {e}"))
}

/// the installed sparse packages called `name`, by full name.
fn installed(manager: &PackageManager, name: &str) -> Result<Vec<String>, String> {
    let packages = manager
        .FindPackages()
        .map_err(|e| format!("cannot list packages: {e}"))?;
    let mut out = Vec::new();
    for package in packages {
        let package: Package = package;
        let Ok(id) = package.Id() else { continue };
        if id.Name().is_ok_and(|n| n == name)
            && let Ok(full) = id.FullName()
        {
            out.push(full.to_string());
        }
    }
    Ok(out)
}

/// registers the sparse package `package` for this user, with `external`
/// as its external location, and returns its full name. an older version
/// of the same package is removed first.
///
/// # Errors
///
/// when Windows refuses the package, with its message.
pub fn register(name: &str, package: &Path, external: &Path) -> Result<String, String> {
    let manager = PackageManager::new().map_err(|e| format!("no package manager: {e}"))?;
    for full in installed(&manager, name)? {
        remove_full(&manager, &full)?;
    }
    let options = AddPackageOptions::new().map_err(|e| e.to_string())?;
    options
        .SetExternalLocationUri(&uri(&file_uri(external))?)
        .map_err(|e| e.to_string())?;
    let operation = manager
        .AddPackageByUriAsync(&uri(&file_uri(package))?, &options)
        .map_err(|e| format!("cannot register {}: {e}", package.display()))?;
    operation
        .join()
        .map_err(|e| format!("windows did not register {}: {e}", package.display()))?;
    installed(&manager, name)?
        .into_iter()
        .next()
        .ok_or_else(|| format!("{name} registered but cannot be found"))
}

/// whether a sparse package called `name` is registered for this user.
///
/// # Errors
///
/// when the packages cannot be listed.
pub fn registered(name: &str) -> Result<bool, String> {
    let manager = PackageManager::new().map_err(|e| format!("no package manager: {e}"))?;
    Ok(!installed(&manager, name)?.is_empty())
}

/// removes the sparse packages called `name` for this user. gone already
/// is fine.
///
/// # Errors
///
/// when Windows refuses to remove one.
pub fn remove(name: &str) -> Result<(), String> {
    let manager = PackageManager::new().map_err(|e| format!("no package manager: {e}"))?;
    for full in installed(&manager, name)? {
        remove_full(&manager, &full)?;
    }
    Ok(())
}

fn remove_full(manager: &PackageManager, full: &str) -> Result<(), String> {
    manager
        .RemovePackageAsync(&HSTRING::from(full))
        .map_err(|e| format!("cannot remove {full}: {e}"))?
        .join()
        .map(|_| ())
        .map_err(|e| format!("cannot remove {full}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbprints_are_forty_hex_digits() {
        let bytes = thumbprint_bytes("00112233445566778899aabbccddeeff00112233").unwrap();
        assert_eq!(bytes[0], 0x00);
        assert_eq!(bytes[19], 0x33);
        assert!(thumbprint_bytes("0011").is_err());
        assert!(thumbprint_bytes(&"g".repeat(40)).is_err());
    }

    #[test]
    fn file_uris_escape_what_a_uri_cannot_carry() {
        assert_eq!(
            file_uri(Path::new(r"C:\Apps\my app\pkg.msix")),
            "file:///C:/Apps/my%20app/pkg.msix"
        );
    }
}
