mod args;
mod build;
mod bundle;
mod check;
mod init;
mod inspect;
mod kagofile;
mod lifecycle;
pub mod setup;
pub mod uninstaller;
mod update;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use args::Args;
use kago::diagnostic::Diagnostics;
use kago::manifest::{self, Manifest};
use kago::platform;

const USAGE: &str = "\
usage: kago <command>

commands:
  init [dir] [--id <package-id>] [--force]
                write a starter Kagofile, filled in from Cargo.toml,
                pyproject.toml or package.json
  check [manifest] [--target <target>]... [--json]
                validate the Kagofile and resolve it for each target
                (default: the host)
  inspect <setup.exe> [--plan] [--json]
                what a built setup holds: package, components, pages,
                prerequisites; --plan lists every step it would take
  build [manifest] [--target <target>] [--scope user|machine]
        [--components <a,b>] [--out <dir>] [--no-sign] [--no-build]
                run the Kagofile's `build` lines, then build the setup
                executable (default out: dist), signed when the Kagofile
                has a `sign` block
  install [manifest] [--scope user|machine] [--components <a,b>] [--location <dir>]
          [--set <field>=<value>]...
                install the manifest on this machine; --set answers a
                field of the package's own pages
  uninstall <package-id> [--scope user|machine] [--purge]
                remove everything the install owns; --purge also removes
                the user's settings and data for it
  verify <package-id> [--scope user|machine]
                check installed files against the receipt
  status [package-id] [--scope user|machine] [--json]
                list installed packages
  update [<package-id>] [--check] [--silent]
                install newer versions from where the Kagofile's `update`
                line points; --check only says what is newer
  version       print kago's version

manifest is a Kagofile or the directory holding one (default: .)
targets look like windows-x86_64, macos-aarch64, linux-x86_64-musl
";

pub fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (command, rest) = if let Some((c, rest)) = args.split_first() {
        (c.as_str(), rest)
    } else {
        eprint!("{USAGE}");
        return ExitCode::FAILURE;
    };
    let result = match command {
        "init" => Args::parse_with(rest, &["--id"], &["--force"]).and_then(|a| init::run(&a)),
        "check" => Args::parse_with(rest, &["--target"], &["--json"]).and_then(|a| check::run(&a)),
        "inspect" => {
            Args::parse_with(rest, &[], &["--plan", "--json"]).and_then(|a| inspect::run(&a))
        }
        "build" => Args::parse_with(
            rest,
            &["--target", "--scope", "--components", "--out"],
            &["--no-sign", "--no-build"],
        )
        .and_then(|a| build::run(&a)),
        "install" => Args::parse(rest, &["--scope", "--components", "--location", "--set"])
            .and_then(|a| lifecycle::install(&a)),
        "uninstall" => Args::parse_with(rest, &["--scope"], &["--purge"])
            .and_then(|a| lifecycle::uninstall(&a)),
        "verify" => Args::parse(rest, &["--scope"]).and_then(|a| lifecycle::verify(&a)),
        "status" => {
            Args::parse_with(rest, &["--scope"], &["--json"]).and_then(|a| lifecycle::status(&a))
        }
        "update" => {
            Args::parse_with(rest, &[], &["--check", "--silent"]).and_then(|a| update::run(&a))
        }
        "explorer-trust" => explorer_trust(rest),
        "explorer-untrust" => explorer_untrust(rest),
        "version" | "--version" | "-V" => {
            println!("kago {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => Err(format!("unknown command `{command}`\n\n{USAGE}")),
    };
    match result {
        Ok(code) => code,
        Err(message) => {
            eprintln!("kago: {message}");
            ExitCode::FAILURE
        }
    }
}

/// the elevated step of an explorer menu install: `explorer-trust <file>
/// <sha-1>` trusts the publisher certificate `publisher.cer` of the install,
/// and only that, when it is the certificate with that thumbprint. an
/// install for one person starts this after its UAC prompt.
///
/// the caller runs without rights and the file sits where the user can
/// write, so neither is taken on its word: run from a setup, the thumbprint
/// must be the one in the setup's own plan, fixed at build time and read
/// from the running image, which can't change under it. `trust` then checks
/// the file has that thumbprint.
fn explorer_trust(rest: &[String]) -> Result<ExitCode, String> {
    let [file, thumbprint] = rest else {
        return Err("usage: kago explorer-trust <publisher.cer> <sha-1>".to_owned());
    };
    if !platform::is_elevated() {
        return Err("trusting a publisher needs administrator rights".to_owned());
    }
    if let Some(planned) = planned_thumbprint()
        && !planned.eq_ignore_ascii_case(thumbprint)
    {
        return Err("that is not the publisher this setup was built with".to_owned());
    }
    if Path::new(file).file_name().and_then(|n| n.to_str())
        != Some(kago::explorer_menu::CERTIFICATE)
    {
        return Err(format!(
            "`{file}` is not an explorer menu certificate, {}",
            kago::explorer_menu::CERTIFICATE
        ));
    }
    platform::host()?.trust_publisher(Path::new(file), thumbprint)?;
    Ok(ExitCode::SUCCESS)
}

/// the publisher thumbprint in the running setup's own plan; none when
/// this kago is not a setup (a `kago install` from the command line, where
/// the person runs their own Kagofile).
fn planned_thumbprint() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let embedded = kago::format::setup::embedded(&exe).ok()??;
    let container = kago::container::Container::open(&exe, embedded.offset).ok()?;
    container
        .header
        .plan
        .operations
        .iter()
        .find_map(|op| match op {
            kago::install::Operation::TrustPublisher { thumbprint, .. } => Some(thumbprint.clone()),
            _ => None,
        })
}

/// the elevated step of an explorer menu uninstall: `explorer-untrust <sha-1>`.
fn explorer_untrust(rest: &[String]) -> Result<ExitCode, String> {
    let [thumbprint] = rest else {
        return Err("usage: kago explorer-untrust <sha-1>".to_owned());
    };
    if !platform::is_elevated() {
        return Err("removing a trusted publisher needs administrator rights".to_owned());
    }
    platform::host()?.untrust_publisher(thumbprint)?;
    Ok(ExitCode::SUCCESS)
}

/// `Kagofile` path from an optional file-or-directory argument.
fn manifest_path(arg: Option<&str>) -> PathBuf {
    let path = Path::new(arg.unwrap_or("."));
    if path.is_dir() {
        path.join(manifest::FILE_NAME)
    } else {
        path.to_path_buf()
    }
}

/// prints diagnostics to stderr, blank line between each.
fn report(diagnostics: &Diagnostics) {
    for d in diagnostics {
        eprintln!("{d}\n");
    }
}

/// loads and reports. `None` when the manifest has errors.
fn load(path: &Path) -> Option<Manifest> {
    let (manifest, diagnostics) = Manifest::load(path);
    report(&diagnostics);
    manifest
}
