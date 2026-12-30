//! names derived from the package id and the entry's title, so an update
//! keeps the same package and the same handler class.

use sha2::{Digest, Sha256};

/// the sparse package's name: letters, digits, `.` and `-`, 3 to 50 long.
/// a longer id keeps its first 41 characters and a hash of the whole.
///
/// # Errors
///
/// when the id is too short to make a name.
pub fn package_name(id: &str) -> Result<String, String> {
    let mut name: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if name.len() > 50 {
        let hash = hex(&Sha256::digest(id.as_bytes())[..4]);
        name.truncate(41);
        name.push('-');
        name.push_str(&hash);
    }
    if name.len() < 3 {
        return Err(format!(
            "`{id}` is too short to name an explorer menu package"
        ));
    }
    Ok(name)
}

/// the handler class for the entry `title` of the package `id`, with
/// braces, as a version 5 style GUID from sha-256 of both.
#[must_use]
pub fn clsid(id: &str, title: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"kago explorer menu\0");
    hash.update(id.as_bytes());
    hash.update([0]);
    hash.update(title.as_bytes());
    let digest = hash.finalize();
    let mut b = [0u8; 16];
    b.copy_from_slice(&digest[..16]);
    b[6] = (b[6] & 0x0f) | 0x50;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{{{}-{}-{}-{}-{}}}",
        hex(&b[0..4]),
        hex(&b[4..6]),
        hex(&b[6..8]),
        hex(&b[8..10]),
        hex(&b[10..16])
    )
}

/// the certificate name for `publisher`, `CN=<publisher>`. only letters,
/// digits, spaces and `.-_` are taken, so no character needs escaping in a
/// distinguished name.
///
/// # Errors
///
/// on an empty name, one longer than 64 characters, or any other character.
pub fn check_publisher(publisher: &str) -> Result<String, String> {
    let name = publisher.trim();
    if name.is_empty() {
        return Err("the explorer menu needs a `publisher`".to_owned());
    }
    if name.chars().count() > 64 {
        return Err(format!("publisher `{name}` is longer than 64 characters"));
    }
    if let Some(c) = name
        .chars()
        .find(|c| !(c.is_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_')))
    {
        return Err(format!(
            "publisher `{name}` has {c:?}; an explorer menu takes letters, digits, spaces and `.-_` in it"
        ));
    }
    Ok(format!("CN={name}"))
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names_take_only_what_msix_takes() {
        assert_eq!(package_name("dev.eira.ligase").unwrap(), "dev.eira.ligase");
        assert_eq!(
            package_name("dev.skuld.lunia.lunia office").unwrap(),
            "dev.skuld.lunia.lunia-office"
        );
        let long = package_name(&format!("dev.eira.{}", "x".repeat(60))).unwrap();
        assert_eq!(long.len(), 50, "{long}");
        assert_eq!(
            long,
            package_name(&format!("dev.eira.{}", "x".repeat(60))).unwrap(),
            "stable"
        );
        assert!(package_name("ab").is_err());
    }

    #[test]
    fn a_class_follows_the_package_and_title_and_stays_put() {
        let a = clsid("dev.eira.ligase", "Open with Ligase");
        assert_eq!(a, clsid("dev.eira.ligase", "Open with Ligase"));
        assert_ne!(a, clsid("dev.eira.other", "Open with Ligase"));
        assert_ne!(a, clsid("dev.eira.ligase", "Open"));
        assert_eq!(a.len(), 38, "{a}");
        assert_eq!(a.as_bytes()[15], b'5', "version 5 style: {a}");
    }

    #[test]
    fn publishers_become_distinguished_names_or_are_refused() {
        assert_eq!(check_publisher("Eira").unwrap(), "CN=Eira");
        assert_eq!(check_publisher(" Skuld Norn ").unwrap(), "CN=Skuld Norn");
        for bad in ["", "Eira, Inc", "a=b", "x\"y", "a\\b", &"x".repeat(65)] {
            assert!(check_publisher(bad).is_err(), "{bad}");
        }
    }
}
