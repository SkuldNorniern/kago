//! the sparse package's `AppxManifest.xml`: an identity, the handler as a
//! COM server and the right-click verbs. its paths are relative to the
//! install folder, the package's external location.

use std::fmt::Write;

use crate::manifest::MenuItem;

/// what the manifest says about one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sparse<'a> {
    /// the package's name, from [`super::package_name`].
    pub name: &'a str,
    /// `CN=<publisher>`, the certificate's subject.
    pub publisher: &'a str,
    /// the publisher as people read it.
    pub publisher_name: &'a str,
    /// the package's name as people read it, shown by Windows.
    pub display_name: &'a str,
    /// `a.b.c.d`, four numbers.
    pub version: &'a str,
    /// the handler class, braced.
    pub clsid: &'a str,
    /// the verb's id: letters and digits only.
    pub verb: &'a str,
    /// the entry's text.
    pub title: &'a str,
    /// where the entry shows.
    pub on: &'a [MenuItem],
    /// the program, relative to the install folder, `\` separated.
    pub executable: &'a str,
    /// the handler dll, relative to the install folder.
    pub library: &'a str,
    /// the logo, relative to the install folder.
    pub logo: &'a str,
}

/// the manifest text for `sparse`. the package has nothing but this file.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn manifest(sparse: &Sparse) -> String {
    let mut out = String::new();
    let _ = writeln!(out, r#"<?xml version="1.0" encoding="utf-8"?>"#);
    let _ = writeln!(
        out,
        r#"<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10" xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10" xmlns:uap10="http://schemas.microsoft.com/appx/manifest/uap/windows10/10" xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities" xmlns:desktop4="http://schemas.microsoft.com/appx/manifest/desktop/windows10/4" xmlns:desktop5="http://schemas.microsoft.com/appx/manifest/desktop/windows10/5" xmlns:com="http://schemas.microsoft.com/appx/manifest/com/windows10" IgnorableNamespaces="uap rescap desktop4 desktop5 uap10 com">"#
    );
    let _ = writeln!(
        out,
        r#"  <Identity Name="{}" Publisher="{}" Version="{}" ProcessorArchitecture="neutral" />"#,
        escape(sparse.name),
        escape(sparse.publisher),
        escape(sparse.version)
    );
    let _ = writeln!(out, "  <Properties>");
    let _ = writeln!(
        out,
        "    <DisplayName>{}</DisplayName>",
        escape(sparse.display_name)
    );
    let _ = writeln!(
        out,
        "    <PublisherDisplayName>{}</PublisherDisplayName>",
        escape(sparse.publisher_name)
    );
    let _ = writeln!(out, "    <Logo>{}</Logo>", escape(sparse.logo));
    let _ = writeln!(
        out,
        "    <uap10:AllowExternalContent>true</uap10:AllowExternalContent>"
    );
    let _ = writeln!(out, "  </Properties>");
    let _ = writeln!(out, "  <Dependencies>");
    let _ = writeln!(
        out,
        r#"    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.22000.0" MaxVersionTested="10.0.26100.0" />"#
    );
    let _ = writeln!(out, "  </Dependencies>");
    let _ = writeln!(out, "  <Capabilities>");
    let _ = writeln!(out, r#"    <rescap:Capability Name="runFullTrust" />"#);
    let _ = writeln!(
        out,
        r#"    <rescap:Capability Name="unvirtualizedResources" />"#
    );
    let _ = writeln!(out, "  </Capabilities>");
    let _ = writeln!(out, "  <Applications>");
    let _ = writeln!(
        out,
        r#"    <Application Id="App" Executable="{}" uap10:TrustLevel="mediumIL" uap10:RuntimeBehavior="win32App">"#,
        escape(sparse.executable)
    );
    let _ = writeln!(
        out,
        r#"      <uap:VisualElements DisplayName="{}" Description="{}" Square150x150Logo="{}" Square44x44Logo="{}" BackgroundColor="transparent" AppListEntry="none" />"#,
        escape(sparse.display_name),
        escape(sparse.title),
        escape(sparse.logo),
        escape(sparse.logo)
    );
    let _ = writeln!(out, "      <Extensions>");
    let _ = writeln!(
        out,
        r#"        <desktop4:Extension Category="windows.fileExplorerContextMenus">"#
    );
    let _ = writeln!(out, "          <desktop4:FileExplorerContextMenus>");
    for item in sparse.on {
        let _ = writeln!(
            out,
            r#"            <desktop5:ItemType Type="{}">"#,
            item_type(*item)
        );
        let _ = writeln!(
            out,
            r#"              <desktop5:Verb Id="{}" Clsid="{}" />"#,
            escape(sparse.verb),
            escape(bare_clsid(sparse.clsid))
        );
        let _ = writeln!(out, "            </desktop5:ItemType>");
    }
    let _ = writeln!(out, "          </desktop4:FileExplorerContextMenus>");
    let _ = writeln!(out, "        </desktop4:Extension>");
    let _ = writeln!(
        out,
        r#"        <com:Extension Category="windows.comServer">"#
    );
    let _ = writeln!(out, "          <com:ComServer>");
    let _ = writeln!(
        out,
        r#"            <com:SurrogateServer DisplayName="{}">"#,
        escape(sparse.display_name)
    );
    let _ = writeln!(
        out,
        r#"              <com:Class Id="{}" Path="{}" ThreadingModel="STA" />"#,
        escape(bare_clsid(sparse.clsid)),
        escape(sparse.library)
    );
    let _ = writeln!(out, "            </com:SurrogateServer>");
    let _ = writeln!(out, "          </com:ComServer>");
    let _ = writeln!(out, "        </com:Extension>");
    let _ = writeln!(out, "      </Extensions>");
    let _ = writeln!(out, "    </Application>");
    let _ = writeln!(out, "  </Applications>");
    let _ = writeln!(out, "</Package>");
    out
}

/// the Explorer item type a menu item is: any file, a folder, or the
/// empty space inside a folder.
const fn item_type(item: MenuItem) -> &'static str {
    match item {
        MenuItem::Files => "*",
        MenuItem::Folders => "Directory",
        MenuItem::Background => r"Directory\Background",
    }
}

/// text for an XML attribute or element.
/// the manifest schema takes a class id bare, without braces: `{x}` fails
/// makeappx with C00CE169.
fn bare_clsid(clsid: &str) -> &str {
    clsid.trim_matches(['{', '}'])
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(on: &[MenuItem]) -> String {
        manifest(&Sparse {
            name: "dev.eira.ligase",
            publisher: "CN=Eira",
            publisher_name: "Eira",
            display_name: "Ligase & friends",
            version: "1.4.0.0",
            clsid: "{6a1f6b13-3b82-58a1-9e06-7bb0a6d0bffd}",
            verb: "Kago6a1f6b13",
            title: "Open with Ligase",
            on,
            executable: r"bin\ligase.exe",
            library: r"explorer-menu\kago_explorer.dll",
            logo: r"explorer-menu\logo.png",
        })
    }

    /// the whole file for folders and the empty space in one, as the probe
    /// on windows 11 proved it; a change to the layout shows up here.
    #[test]
    fn folders_and_their_background_get_the_manifest_windows_11_takes() {
        assert_eq!(sample(&[MenuItem::Folders, MenuItem::Background]), SNAPSHOT);
    }

    #[test]
    fn files_get_the_any_file_type() {
        assert!(sample(&[MenuItem::Files]).contains(r#"ItemType Type="*">"#));
        assert!(!sample(&[MenuItem::Files]).contains("Directory"));
    }

    #[test]
    fn the_handler_is_the_path_of_the_class_and_names_are_escaped() {
        let text = sample(&[MenuItem::Folders]);
        assert!(text.contains(r#"Path="explorer-menu\kago_explorer.dll""#));
        assert!(text.contains("Ligase &amp; friends"));
        assert!(!text.contains("Ligase & friends"));
    }

    const SNAPSHOT: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10" xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10" xmlns:uap10="http://schemas.microsoft.com/appx/manifest/uap/windows10/10" xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities" xmlns:desktop4="http://schemas.microsoft.com/appx/manifest/desktop/windows10/4" xmlns:desktop5="http://schemas.microsoft.com/appx/manifest/desktop/windows10/5" xmlns:com="http://schemas.microsoft.com/appx/manifest/com/windows10" IgnorableNamespaces="uap rescap desktop4 desktop5 uap10 com">
  <Identity Name="dev.eira.ligase" Publisher="CN=Eira" Version="1.4.0.0" ProcessorArchitecture="neutral" />
  <Properties>
    <DisplayName>Ligase &amp; friends</DisplayName>
    <PublisherDisplayName>Eira</PublisherDisplayName>
    <Logo>explorer-menu\logo.png</Logo>
    <uap10:AllowExternalContent>true</uap10:AllowExternalContent>
  </Properties>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.22000.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Capabilities>
    <rescap:Capability Name="runFullTrust" />
    <rescap:Capability Name="unvirtualizedResources" />
  </Capabilities>
  <Applications>
    <Application Id="App" Executable="bin\ligase.exe" uap10:TrustLevel="mediumIL" uap10:RuntimeBehavior="win32App">
      <uap:VisualElements DisplayName="Ligase &amp; friends" Description="Open with Ligase" Square150x150Logo="explorer-menu\logo.png" Square44x44Logo="explorer-menu\logo.png" BackgroundColor="transparent" AppListEntry="none" />
      <Extensions>
        <desktop4:Extension Category="windows.fileExplorerContextMenus">
          <desktop4:FileExplorerContextMenus>
            <desktop5:ItemType Type="Directory">
              <desktop5:Verb Id="Kago6a1f6b13" Clsid="6a1f6b13-3b82-58a1-9e06-7bb0a6d0bffd" />
            </desktop5:ItemType>
            <desktop5:ItemType Type="Directory\Background">
              <desktop5:Verb Id="Kago6a1f6b13" Clsid="6a1f6b13-3b82-58a1-9e06-7bb0a6d0bffd" />
            </desktop5:ItemType>
          </desktop4:FileExplorerContextMenus>
        </desktop4:Extension>
        <com:Extension Category="windows.comServer">
          <com:ComServer>
            <com:SurrogateServer DisplayName="Ligase &amp; friends">
              <com:Class Id="6a1f6b13-3b82-58a1-9e06-7bb0a6d0bffd" Path="explorer-menu\kago_explorer.dll" ThreadingModel="STA" />
            </com:SurrogateServer>
          </com:ComServer>
        </com:Extension>
      </Extensions>
    </Application>
  </Applications>
</Package>
"#;
}
