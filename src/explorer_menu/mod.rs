//! the Windows 11 top-level right-click entry: names and ids derived from
//! the package, the sparse package's manifest and the handler's settings
//! file. the packing and signing side is in `pack`.

mod identity;
mod manifest;
pub mod pack;

pub use identity::{check_publisher, clsid, package_name};
pub use manifest::{Sparse, manifest};

/// the folder under `{app}` that holds the handler, its settings, the
/// sparse package and the logo.
pub const FOLDER: &str = "explorer-menu";
/// the handler dll, the file name `kago-explorer` builds.
pub const LIBRARY: &str = "kago_explorer.dll";
/// the settings file the handler reads beside itself.
pub const SETTINGS: &str = kago_explorer::FILE_NAME;
/// the sparse package.
pub const PACKAGE: &str = "package.msix";
/// the logo the package shows.
pub const LOGO: &str = "logo.png";
/// the certificate of a self-signed publisher, trusted at install.
pub const CERTIFICATE: &str = "publisher.cer";
/// the lowest Windows build with the top-level menu: Windows 11.
pub const MIN_OS: &str = "10.0.22000";

/// the settings file the handler reads beside itself, for one entry.
#[must_use]
pub fn settings(
    clsid: &str,
    title: &str,
    program: &str,
    icon: &str,
    arguments: &[String],
) -> String {
    kago_explorer::Config {
        clsid: clsid.trim_matches(['{', '}']).to_owned(),
        title: title.to_owned(),
        program: program.to_owned(),
        icon: icon.to_owned(),
        args: arguments.to_vec(),
    }
    .to_text()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_file_is_what_the_handler_reads_back() {
        let text = settings(
            "{6a1f6b13-3b82-58a1-9e06-7bb0a6d0bffd}",
            "Open with Ligase",
            r"C:\Apps\Ligase\bin\ligase.exe",
            r"C:\Apps\Ligase\bin\ligase.exe,0",
            &["%1".to_owned()],
        );
        assert!(
            text.starts_with("clsid=6a1f6b13-3b82-58a1-9e06-7bb0a6d0bffd\n"),
            "{text}"
        );
        let read = kago_explorer::Config::parse(&text).expect("the handler reads it");
        assert_eq!(read.title, "Open with Ligase");
        assert_eq!(read.args_for(r"D:\work"), [r"D:\work"]);
    }
}
