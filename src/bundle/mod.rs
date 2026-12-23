//! macOS app bundles and the disk images that hold them. the bundle, its
//! Info.plist and the groups of apps are plain data and build on any host;
//! only the disk image and the signature need macOS's own tools.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::manifest::{Context, Edit, File, Manifest, Place};
use crate::package::{Os, Target};

/// how a program takes a file type. `Owner` is the program that opens
/// it by default, `Alternate` only one of the Open with choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rank {
    Owner,
    Alternate,
}

impl Rank {
    const fn key(self) -> &'static str {
        match self {
            Self::Owner => "Owner",
            Self::Alternate => "Alternate",
        }
    }
}

/// one file type an app opens, from its `file-type` or `open-with` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocType {
    /// the extension without its dot, like `lphoto`.
    pub extension: String,
    pub name: String,
    pub rank: Rank,
    /// the type's identifier, for a type the bundle declares itself
    /// (`file-type` lines only).
    pub uti: Option<String>,
    /// the icon its files show: an `.icns` beside the `.ico` the line names,
    /// relative to the Kagofile, and its file name in Resources.
    pub icon: Option<(String, String)>,
}

/// one app's bundle: what goes in it and which files it opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// the app's id in the Kagofile, like `lunia-photo`.
    pub id: String,
    /// the bundle is `<name>.app`; the first component's name, or the id.
    pub name: String,
    /// `CFBundleIdentifier`: the package id, then the app id.
    pub bundle_id: String,
    pub version: String,
    /// the executable's file name inside Contents/MacOS.
    pub executable: String,
    /// the executable as the Kagofile names it, relative to the Kagofile.
    pub exe_source: String,
    /// an `.icns` as the Kagofile names it, and its file name in Resources.
    pub icon: Option<(String, String)>,
    pub types: Vec<DocType>,
    /// the components this app's files belong to, for `suite` groups.
    pub components: Vec<String>,
}

/// every app with a `macos` file for `target`, in Kagofile order. the
/// file types come from the `file-type` and `open-with` lines, read back
/// from the registry values they set, so Windows and macOS agree on them.
#[must_use]
pub fn collect(manifest: &Manifest, target: Target) -> Vec<App> {
    if target.os() != Os::Macos {
        return Vec::new();
    }
    let cx = Context::target(target);
    let files: Vec<&File> = manifest
        .files
        .iter()
        .filter(|f| f.when.matches(&cx))
        .collect();
    let mut apps: Vec<App> = Vec::new();
    for file in files.iter().filter(|f| !is_image(&f.source)) {
        let Some(id) = &file.logical_id else {
            continue;
        };
        let index = apps.iter().position(|a| a.id == *id).unwrap_or_else(|| {
            apps.push(App {
                id: id.clone(),
                name: id.clone(),
                bundle_id: format!("{}.{id}", manifest.package.id),
                version: manifest.package.version.to_string(),
                executable: basename(&file.source).to_owned(),
                exe_source: file.source.clone(),
                icon: None,
                types: Vec::new(),
                components: Vec::new(),
            });
            apps.len() - 1
        });
        if let Some(component) = &file.component
            && !apps[index].components.contains(component)
        {
            apps[index].components.push(component.clone());
        }
    }
    for app in &mut apps {
        let icon_id = format!("{}-icon", app.id);
        let icon = files
            .iter()
            .find(|f| f.logical_id.as_deref() == Some(icon_id.as_str()) && is_icns(&f.source));
        if let Some(icon) = icon {
            app.icon = Some((icon.source.clone(), basename(&icon.source).to_owned()));
        }
        if let Some(component) = app.components.first().and_then(|c| manifest.component(c)) {
            app.name.clone_from(&component.name);
        }
    }
    for (extension, name, rank, program, icon) in doc_types(manifest, &cx) {
        let program_stem = stem(basename(&program));
        let Some(app) = apps
            .iter_mut()
            .find(|a| stem(&a.executable).eq_ignore_ascii_case(program_stem))
        else {
            continue;
        };
        if app
            .types
            .iter()
            .any(|t| t.extension == extension && t.rank == rank)
        {
            continue;
        }
        let uti = (rank == Rank::Owner).then(|| format!("{}.{extension}", manifest.package.id));
        app.types.push(DocType {
            extension,
            name,
            rank,
            uti,
            icon: icon.and_then(|i| icns_beside(&files, &i)),
        });
    }
    apps
}

/// the apps of a `suite` group: those with a file in one of `components`.
#[must_use]
pub fn in_group<'a>(apps: &'a [App], components: &[String]) -> Vec<&'a App> {
    apps.iter()
        .filter(|a| a.components.iter().any(|c| components.contains(c)))
        .collect()
}

/// the `.icns` beside the source of the installed icon `installed`, and the
/// name it gets in Resources. an app's own icon can have the same file name,
/// so this one is `<name>-document.icns`.
fn icns_beside(files: &[&File], installed: &str) -> Option<(String, String)> {
    let name = basename(installed);
    let source = files
        .iter()
        .map(|f| f.source.as_str())
        .find(|s| has_extension(s, &["ico"]) && basename(s).eq_ignore_ascii_case(name))?;
    Some((
        format!("{}.icns", stem(source)),
        format!("{}-document.icns", stem(basename(source))),
    ))
}

/// what [`doc_types`] reads: extension, shown name, rank, program path and
/// icon path.
type Found = (String, String, Rank, String, Option<String>);

/// `(extension, shown name, rank, program path, icon path)` for each file type that a
/// `file-type` or `open-with` line sets. the program's registry key gives
/// the name and the command.
fn doc_types(manifest: &Manifest, cx: &Context<'_>) -> Vec<Found> {
    let entries: Vec<(String, &str, &str)> = manifest
        .changes
        .iter()
        .filter(|c| c.edit == Edit::Set && c.when.matches(cx))
        .filter_map(|c| match &c.place {
            Place::Registry { key, name } => {
                Some((normal_key(key), name.as_str(), c.value.as_str()?))
            }
            _ => None,
        })
        .collect();
    let value = |key: &str, name: &str| {
        entries
            .iter()
            .find(|(k, n, _)| k == key && *n == name)
            .map(|(_, _, v)| *v)
    };
    let mut found = Vec::new();
    for (key, name, progid_value) in &entries {
        let Some(ext) = key.strip_prefix(CLASSES).and_then(|k| k.strip_prefix('.')) else {
            continue;
        };
        let (extension, rank, progid) = if name.is_empty() && !ext.contains('\\') {
            (ext, Rank::Owner, *progid_value)
        } else if let Some(extension) = ext.strip_suffix("\\openwithprogids") {
            (extension, Rank::Alternate, *name)
        } else {
            continue;
        };
        let class = format!("{CLASSES}{}", progid.to_ascii_lowercase());
        let Some(command) = value(&format!("{class}\\shell\\open\\command"), "") else {
            continue;
        };
        let shown = value(&class, "FriendlyTypeName")
            .or_else(|| value(&class, ""))
            .unwrap_or(progid);
        found.push((
            extension.to_owned(),
            shown.to_owned(),
            rank,
            program_of(command).to_owned(),
            value(&format!("{class}\\defaulticon"), "")
                .map(|i| i.rsplit_once(',').map_or(i, |(path, _)| path).to_owned()),
        ));
    }
    found
}

const CLASSES: &str = "software\\classes\\";

/// the key in lowercase, without a `HKCU\` or `HKLM\` root.
fn normal_key(key: &str) -> String {
    let rest = ["HKCU\\", "HKLM\\"]
        .iter()
        .find_map(|root| {
            let head = key.get(..root.len())?;
            head.eq_ignore_ascii_case(root).then(|| &key[root.len()..])
        })
        .unwrap_or(key);
    rest.to_ascii_lowercase()
}

/// the program a `shell\open\command` starts: its first quoted word, or
/// its first word.
fn program_of(command: &str) -> &str {
    match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest),
        None => command.split_whitespace().next().unwrap_or(command),
    }
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// a file name without its last extension: `lunia-photo.exe` is
/// `lunia-photo`.
fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// whether `path` ends in one of `extensions`, in any case.
fn has_extension(path: &str, extensions: &[&str]) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| extensions.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

fn is_icns(path: &str) -> bool {
    has_extension(path, &["icns"])
}

fn is_image(path: &str) -> bool {
    has_extension(path, &["icns", "ico"])
}

/// Info.plist for `app`: the bundle's names, its version and the file
/// types it opens. a type the program owns is declared as well.
#[must_use]
pub fn info_plist(app: &App) -> String {
    let mut out = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
        "<plist version=\"1.0\">\n<dict>\n",
    ));
    push_text(&mut out, 1, "CFBundleDevelopmentRegion", "en");
    push_text(&mut out, 1, "CFBundleDisplayName", &app.name);
    push_text(&mut out, 1, "CFBundleExecutable", &app.executable);
    if let Some((_, icon)) = &app.icon {
        push_text(&mut out, 1, "CFBundleIconFile", icon);
    }
    push_text(&mut out, 1, "CFBundleIdentifier", &app.bundle_id);
    push_text(&mut out, 1, "CFBundleInfoDictionaryVersion", "6.0");
    push_text(&mut out, 1, "CFBundleName", &app.name);
    push_text(&mut out, 1, "CFBundlePackageType", "APPL");
    push_text(&mut out, 1, "CFBundleShortVersionString", &app.version);
    push_text(&mut out, 1, "CFBundleVersion", &app.version);
    out.push_str("\t<key>NSHighResolutionCapable</key>\n\t<true/>\n");
    if !app.types.is_empty() {
        out.push_str("\t<key>CFBundleDocumentTypes</key>\n\t<array>\n");
        for ty in &app.types {
            out.push_str("\t\t<dict>\n");
            push_text(&mut out, 3, "CFBundleTypeName", &ty.name);
            if let Some((_, icon)) = &ty.icon {
                push_text(&mut out, 3, "CFBundleTypeIconFile", icon);
            }
            push_text(&mut out, 3, "CFBundleTypeRole", "Editor");
            push_text(&mut out, 3, "LSHandlerRank", ty.rank.key());
            push_list(&mut out, 3, "CFBundleTypeExtensions", &[&ty.extension]);
            if let Some(uti) = &ty.uti {
                push_list(&mut out, 3, "LSItemContentTypes", &[uti]);
            }
            out.push_str("\t\t</dict>\n");
        }
        out.push_str("\t</array>\n");
    }
    let exported: Vec<&DocType> = app.types.iter().filter(|t| t.uti.is_some()).collect();
    if !exported.is_empty() {
        out.push_str("\t<key>UTExportedTypeDeclarations</key>\n\t<array>\n");
        for ty in exported {
            out.push_str("\t\t<dict>\n");
            push_text(
                &mut out,
                3,
                "UTTypeIdentifier",
                ty.uti.as_deref().unwrap_or_default(),
            );
            push_text(&mut out, 3, "UTTypeDescription", &ty.name);
            if let Some((_, icon)) = &ty.icon {
                push_text(&mut out, 3, "UTTypeIconFile", icon);
            }
            push_list(&mut out, 3, "UTTypeConformsTo", &["public.data"]);
            out.push_str("\t\t\t<key>UTTypeTagSpecification</key>\n\t\t\t<dict>\n");
            push_list(&mut out, 4, "public.filename-extension", &[&ty.extension]);
            out.push_str("\t\t\t</dict>\n\t\t</dict>\n");
        }
        out.push_str("\t</array>\n");
    }
    out.push_str("</dict>\n</plist>\n");
    out
}

/// a `<key>` with a string value, indented by `depth` tabs.
fn push_text(out: &mut String, depth: usize, key: &str, value: &str) {
    let tabs = "\t".repeat(depth);
    let _ = writeln!(
        out,
        "{tabs}<key>{}</key>\n{tabs}<string>{}</string>",
        escape(key),
        escape(value)
    );
}

/// a `<key>` with an array of strings, indented by `depth` tabs.
fn push_list(out: &mut String, depth: usize, key: &str, values: &[impl AsRef<str>]) {
    let tabs = "\t".repeat(depth);
    let _ = writeln!(out, "{tabs}<key>{}</key>\n{tabs}<array>", escape(key));
    for value in values {
        let _ = writeln!(out, "{tabs}\t<string>{}</string>", escape(value.as_ref()));
    }
    let _ = writeln!(out, "{tabs}</array>");
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// writes `<dir>/<name>.app` with the executable, the icon when the app has
/// one, the document icons (path and name in Resources), `Info.plist` and
/// `PkgInfo`. returns the path of the bundle.
///
/// # Errors
///
/// when a file cannot be copied or written.
pub fn write_app(
    app: &App,
    exe: &Path,
    icon: Option<&Path>,
    documents: &[(PathBuf, String)],
    dir: &Path,
) -> Result<PathBuf, String> {
    let bundle = dir.join(format!("{}.app", app.name));
    let contents = bundle.join("Contents");
    let macos = contents.join("MacOS");
    let resources = contents.join("Resources");
    for path in [&macos, &resources] {
        fs::create_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let program = macos.join(&app.executable);
    fs::copy(exe, &program).map_err(|e| format!("{}: {e}", exe.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("{}: {e}", program.display()))?;
    }
    if let (Some((_, name)), Some(icon)) = (&app.icon, icon) {
        let to = resources.join(name);
        fs::copy(icon, &to).map_err(|e| format!("{}: {e}", icon.display()))?;
    }
    for (icon, name) in documents {
        fs::copy(icon, resources.join(name)).map_err(|e| format!("{}: {e}", icon.display()))?;
    }
    let plist = contents.join("Info.plist");
    fs::write(&plist, info_plist(app)).map_err(|e| format!("{}: {e}", plist.display()))?;
    let pkg = contents.join("PkgInfo");
    fs::write(&pkg, "APPL????").map_err(|e| format!("{}: {e}", pkg.display()))?;
    Ok(bundle)
}

/// an `Applications` link in `dir`, so the image installs by dragging.
///
/// # Errors
///
/// when the link cannot be made; off unix, always.
pub fn link_applications(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        let link = dir.join("Applications");
        std::os::unix::fs::symlink("/Applications", &link)
            .map_err(|e| format!("{}: {e}", link.display()))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Err("the Applications link is made on macOS".to_owned())
    }
}

/// a compressed disk image of `dir`, named `volume`, made with hdiutil.
///
/// # Errors
///
/// on a host other than macOS, or when hdiutil fails.
pub fn make_image(dir: &Path, volume: &str, image: &Path) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err(
            "a disk image is made with hdiutil, which only macOS has; build it on a Mac".to_owned(),
        );
    }
    let status = Command::new("hdiutil")
        .args(["create", "-volname", volume, "-srcfolder"])
        .arg(dir)
        .args(["-ov", "-format", "UDZO"])
        .arg(image)
        .status()
        .map_err(|e| format!("hdiutil: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("hdiutil failed for {} ({status})", image.display()))
    }
}

/// an ad hoc signature for a bundle, so Apple Silicon runs it after its
/// files were added. macOS only.
///
/// # Errors
///
/// on a host other than macOS, or when codesign fails.
pub fn sign_adhoc(bundle: &Path) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("codesign runs on macOS only; pass --no-sign off a Mac".to_owned());
    }
    let status = Command::new("codesign")
        .args(["--force", "--sign", "-"])
        .arg(bundle)
        .status()
        .map_err(|e| format!("codesign: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "codesign failed for {} ({status})",
            bundle.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "package dev.eira.lunia
  name Lunia
  version 1.2.3
  description Test
  scope choose

component photo \"Lunia Photo\"
  app lunia-photo
    windows target/dist/release/lunia-photo.exe
    macos target/dist/release/lunia-photo
    icon macos assets/icons/app/lunia-photo.icns
  file-type .lphoto Lunia.Photo \"Lunia Photo document\" {app}/lunia-photo.exe \"Lunia Photo document\" icon={app}/doc/lunia-photo.ico

component write \"Lunia Write\"
  app lunia-write
    windows target/dist/release/lunia-write.exe
    macos target/dist/release/lunia-write
  copy assets/icons/doc/lunia-photo.ico -> {app}/doc/lunia-photo.ico
  open-with .docx Lunia.Write \"Lunia Write\" {app}/lunia-write.exe icon={app}/doc/lunia-photo.ico
  open-with .hwp Lunia.Hwp \"Lunia Write\" {app}/lunia-write.exe

suite \"Lunia Creative\" photo
suite \"Lunia Office\" write
";

    fn parse(source: &str) -> Manifest {
        let (m, d) = Manifest::parse("Kagofile", source);
        assert!(
            !d.has_errors(),
            "{:?}",
            d.iter().map(|x| x.code).collect::<Vec<_>>()
        );
        m.unwrap()
    }

    fn mac() -> Target {
        "macos-aarch64".parse().unwrap()
    }

    fn sample_app() -> App {
        App {
            id: "lunia-photo".to_owned(),
            name: "Lunia Photo".to_owned(),
            bundle_id: "dev.eira.lunia.lunia-photo".to_owned(),
            version: "1.2.3".to_owned(),
            executable: "lunia-photo".to_owned(),
            exe_source: "target/dist/release/lunia-photo".to_owned(),
            icon: Some((
                "assets/icons/app/lunia-photo.icns".to_owned(),
                "lunia-photo.icns".to_owned(),
            )),
            types: vec![DocType {
                extension: "lphoto".to_owned(),
                name: "Lunia Photo document".to_owned(),
                rank: Rank::Owner,
                uti: Some("dev.eira.lunia.lphoto".to_owned()),
                icon: Some((
                    "assets/icons/doc/lunia-photo.icns".to_owned(),
                    "lunia-photo-document.icns".to_owned(),
                )),
            }],
            components: vec!["photo".to_owned()],
        }
    }

    #[test]
    fn apps_and_their_file_types_come_from_the_kagofile() {
        let m = parse(SOURCE);
        let apps = collect(&m, mac());
        assert_eq!(apps.len(), 2, "{apps:?}");
        let photo = &apps[0];
        assert_eq!(photo.name, "Lunia Photo");
        assert_eq!(photo.executable, "lunia-photo");
        assert_eq!(photo.bundle_id, "dev.eira.lunia.lunia-photo");
        assert_eq!(photo.version, "1.2.3");
        assert_eq!(
            photo.icon,
            Some((
                "assets/icons/app/lunia-photo.icns".to_owned(),
                "lunia-photo.icns".to_owned()
            ))
        );
        assert_eq!(
            photo.types,
            [DocType {
                extension: "lphoto".to_owned(),
                name: "Lunia Photo document".to_owned(),
                rank: Rank::Owner,
                uti: Some("dev.eira.lunia.lphoto".to_owned()),
                icon: Some((
                    "assets/icons/doc/lunia-photo.icns".to_owned(),
                    "lunia-photo-document.icns".to_owned(),
                )),
            }]
        );
        let write = &apps[1];
        assert_eq!(write.name, "Lunia Write");
        assert!(write.icon.is_none());
        assert_eq!(write.types[0].icon, photo.types[0].icon);
        assert!(write.types[1].icon.is_none(), "{:?}", write.types[1]);
        let shown: Vec<(&str, Rank, bool)> = write
            .types
            .iter()
            .map(|t| (t.extension.as_str(), t.rank, t.uti.is_some()))
            .collect();
        assert_eq!(
            shown,
            [
                ("docx", Rank::Alternate, false),
                ("hwp", Rank::Alternate, false)
            ]
        );
    }

    #[test]
    fn no_macos_target_means_no_apps() {
        let m = parse(SOURCE);
        let windows = "windows-x86_64".parse().unwrap();
        assert_eq!(collect(&m, windows).len(), 0);
    }

    #[test]
    fn a_suite_takes_the_apps_of_its_components() {
        let m = parse(SOURCE);
        let apps = collect(&m, mac());
        let creative = in_group(&apps, &m.suites[0].components);
        assert_eq!(creative.len(), 1);
        assert_eq!(creative[0].id, "lunia-photo");
        let office = in_group(&apps, &m.suites[1].components);
        assert_eq!(office.len(), 1);
        assert_eq!(office[0].id, "lunia-write");
    }

    #[test]
    fn a_suite_names_components_the_kagofile_has() {
        let (m, d) = Manifest::parse("Kagofile", &format!("{SOURCE}suite \"Bad\" nope\n"));
        assert!(m.is_none());
        assert!(d.has_errors());
    }

    #[test]
    fn the_plist_declares_owned_types_and_lists_the_others() {
        let photo = sample_app();
        let text = info_plist(&photo);
        assert!(text.contains(
            "<key>CFBundleIdentifier</key>\n\t<string>dev.eira.lunia.lunia-photo</string>"
        ));
        assert!(text.contains("<key>CFBundleIconFile</key>\n\t<string>lunia-photo.icns</string>"));
        assert!(text.contains(
            "<key>CFBundleTypeIconFile</key>\n\t\t\t<string>lunia-photo-document.icns</string>"
        ));
        assert!(text.contains("<key>UTTypeIconFile</key>"));
        assert!(text.contains("<string>Owner</string>"));
        assert!(text.contains("<string>dev.eira.lunia.lphoto</string>"));
        assert!(text.contains("<key>UTExportedTypeDeclarations</key>"));
        assert!(text.ends_with("</plist>\n"));

        let write = App {
            id: "lunia-write".to_owned(),
            name: "Lunia Write".to_owned(),
            icon: None,
            types: vec![DocType {
                extension: "docx".to_owned(),
                name: "Lunia Write".to_owned(),
                rank: Rank::Alternate,
                uti: None,
                icon: None,
            }],
            ..sample_app()
        };
        let text = info_plist(&write);
        assert!(text.contains("<string>Alternate</string>"));
        assert!(text.contains("<string>docx</string>"));
        assert!(!text.contains("LSItemContentTypes"));
        assert!(!text.contains("UTExportedTypeDeclarations"));
        assert!(!text.contains("CFBundleIconFile"));
    }

    #[test]
    fn plist_text_is_escaped() {
        let app = App {
            name: "Tom & Jerry <Pro>".to_owned(),
            types: Vec::new(),
            ..sample_app()
        };
        assert!(info_plist(&app).contains("Tom &amp; Jerry &lt;Pro&gt;"));
    }

    #[test]
    fn a_bundle_holds_the_program_icon_and_plist() {
        let dir = std::env::temp_dir().join(format!("kago-bundle-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        let exe = dir.join("exe-source");
        fs::write(&exe, b"program").unwrap();
        let icon = dir.join("icon-source");
        fs::write(&icon, b"icons").unwrap();

        let bundle = write_app(
            &sample_app(),
            &exe,
            Some(&icon),
            &[(icon.clone(), "lunia-photo-document.icns".to_owned())],
            &out,
        )
        .unwrap();
        assert_eq!(bundle, out.join("Lunia Photo.app"));
        assert_eq!(
            fs::read(bundle.join("Contents/MacOS/lunia-photo")).unwrap(),
            b"program"
        );
        assert_eq!(
            fs::read(bundle.join("Contents/Resources/lunia-photo.icns")).unwrap(),
            b"icons"
        );
        assert!(
            bundle
                .join("Contents/Resources/lunia-photo-document.icns")
                .is_file()
        );
        assert_eq!(
            fs::read_to_string(bundle.join("Contents/PkgInfo")).unwrap(),
            "APPL????"
        );
        let plist = fs::read_to_string(bundle.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("<string>dev.eira.lunia.lunia-photo</string>"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_program_and_the_registry_key_are_read_back() {
        assert_eq!(
            program_of(r#""{app}/lunia-write.exe" "%1""#),
            "{app}/lunia-write.exe"
        );
        assert_eq!(program_of("notepad.exe %1"), "notepad.exe");
        assert_eq!(
            normal_key(r"HKCU\Software\Classes\.docx"),
            r"software\classes\.docx"
        );
        assert_eq!(stem("lunia-photo.exe"), "lunia-photo");
        assert_eq!(stem("lunia-photo"), "lunia-photo");
    }
}
