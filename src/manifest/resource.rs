//! checked manifest items that become installed resources.

use super::check::Detect;
use super::path::SemanticPath;
use super::policy::keywords;
use super::selector::Selector;
use crate::diagnostic::Location;

keywords! {
    /// how uninstall and repair treat a file.
    Ownership {
        Owned => "owned",
        Shared => "shared",
        Generated => "generated",
        UserData => "user-data",
        PreserveIfModified => "preserve-if-modified",
        External => "external",
    }
}

keywords! {
    /// which scope a PATH entry or service lands in.
    ResourceScope { User => "user", Machine => "machine", ResolvedInstall => "resolved-install" }
}

keywords! {
    /// `[[paths]] kind` for resource-based PATH entries.
    PathKind { ExecutableParent => "executable-parent" }
}

keywords! {
    /// where a shortcut goes.
    ShortcutLocation { Applications => "applications", Desktop => "desktop" }
}

keywords! {
    ServiceStart { Automatic => "automatic", Manual => "manual" }
}

keywords! {
    ServiceRestart { Never => "never", OnFailure => "on-failure", Always => "always" }
}

keywords! {
    /// when `run` starts its program: once the files are in, or first
    /// thing at uninstall.
    RunAt { Install => "install", Uninstall => "uninstall" }
}

keywords! {
    RequirementKind { Os => "os", Runtime => "runtime", SystemPackage => "system-package" }
}

keywords! {
    RequirementPolicy { Require => "require", InstallIfMissing => "install-if-missing" }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub required: bool,
    pub default: bool,
    pub depends: Vec<String>,
    pub detect: Option<Detect>,
}

/// one `suite "<name>" <component>...` line: the components of one setup
/// on Windows and one disk image on macOS. `dmg` is the same line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suite {
    pub name: String,
    pub components: Vec<String>,
}

impl Suite {
    /// the name as a package id part: lowercase letters and digits, every
    /// other run of characters one dash. empty when the name has none.
    #[must_use]
    pub fn slug(&self) -> String {
        let mut out = String::new();
        for c in self.name.chars() {
            if c.is_ascii_alphanumeric() {
                out.push(c.to_ascii_lowercase());
            } else if !out.is_empty() && !out.ends_with('-') {
                out.push('-');
            }
        }
        out.trim_end_matches('-').to_owned()
    }
}

/// one `[[files]]` entry. variants of the same thing share `logical_id`.
/// `source` is build-side, relative to the manifest directory; a directory
/// source installs its whole tree under `target`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub logical_id: Option<String>,
    pub component: Option<String>,
    pub source: String,
    pub target: SemanticPath,
    pub ownership: Ownership,
    pub when: Selector,
    pub at: Location,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathSource {
    /// directory of the resolved variant of a logical resource.
    Resource {
        id: String,
        kind: PathKind,
    },
    Directory(SemanticPath),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathEntry {
    pub source: PathSource,
    pub scope: ResourceScope,
    pub component: Option<String>,
    pub when: Selector,
    pub at: Location,
}

/// `expect`: a file the build must find, like the manifest a driver
/// folder has to hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expect {
    /// build-side, like `build:driver/driver.manifest`.
    pub source: String,
    /// says what is wrong when it is missing.
    pub message: Option<String>,
    pub component: Option<String>,
    pub when: Selector,
    pub at: Location,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub name: String,
    /// logical resource id.
    pub target: String,
    pub location: ShortcutLocation,
    pub arguments: Vec<String>,
    pub component: Option<String>,
    pub when: Selector,
    pub at: Location,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub id: String,
    pub name: Option<String>,
    /// logical resource id.
    pub command: String,
    pub arguments: Vec<String>,
    pub scope: ResourceScope,
    pub start: ServiceStart,
    pub restart: ServiceRestart,
    pub component: Option<String>,
    pub when: Selector,
    pub at: Location,
}

/// a program and its arguments as the Kagofile names them: an app id, an
/// installed file like `{app}/tools/setup.exe`, or a program on the
/// machine like `regsvr32`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub program: String,
    pub arguments: Vec<String>,
}

/// one `build` step: a program, or a script run by the program its
/// extension calls for, only for the targets `when` picks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildStep {
    pub command: Command,
    pub script: bool,
    pub when: Selector,
}

/// `run`: a program started at install or uninstall. `undo` takes back
/// what it did, on rollback and at uninstall.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub phase: RunAt,
    pub command: Command,
    pub undo: Option<Command>,
    /// at uninstall: a failure stops the uninstall before anything is
    /// closed or removed.
    pub required: bool,
    pub component: Option<String>,
    pub when: Selector,
    pub at: Location,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub id: String,
    pub kind: RequirementKind,
    pub policy: RequirementPolicy,
    pub version: Option<String>,
    pub minimum: Option<String>,
    /// for software: how to find it.
    pub detect: Option<Detect>,
    pub when: Selector,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Icon {
    /// build-side path, relative to the manifest directory.
    pub source: String,
    pub size: Option<u32>,
    pub when: Selector,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slug(name: &str) -> String {
        Suite {
            name: name.to_owned(),
            components: Vec::new(),
        }
        .slug()
    }

    #[test]
    fn suite_names_become_package_id_parts() {
        assert_eq!(slug("Lunia Office"), "lunia-office");
        assert_eq!(slug("Lunia  Creative!"), "lunia-creative");
        assert_eq!(slug("  --Aurea--"), "aurea");
        assert_eq!(slug("Sheet 2"), "sheet-2");
        assert_eq!(slug("한글"), "");
    }
}
