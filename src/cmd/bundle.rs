//! `kago build` for macOS: an `.app` for every app with a `macos` file,
//! then one disk image per `suite` group, or one image for every app.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use kago::bundle::{self, App};
use kago::install::{Sources, folder_name};
use kago::package::Target;
use kago::payload::Payload;

use super::args::Args;
use super::build::Scratch;
use super::kagofile::run_build;
use super::{load, manifest_path};

/// builds the bundles and disk images for a macOS `target` on this Mac.
pub fn run(args: &Args, target: Target) -> Result<ExitCode, String> {
    if Target::host() != Some(target) {
        return Err(format!(
            "a {target} disk image needs a kago built for {target} on that machine; build it on a Mac"
        ));
    }
    let path = manifest_path(args.first());
    let Some(manifest) = load(&path) else {
        return Ok(ExitCode::FAILURE);
    };
    let base = path.parent().unwrap_or(Path::new("."));
    let out = PathBuf::from(args.value("--out").unwrap_or("dist"));
    if !args.flag("--no-build") {
        run_build(&manifest, base, target, &out)?;
    }
    let apps = bundle::collect(&manifest, target);
    if apps.is_empty() {
        return Err(format!(
            "no app has a `macos` file for {target}; add `macos <file>` under an app"
        ));
    }
    let groups: Vec<(String, Vec<&App>)> = if manifest.suites.is_empty() {
        vec![(manifest.package.name.clone(), apps.iter().collect())]
    } else {
        manifest
            .suites
            .iter()
            .map(|suite| {
                (
                    suite.name.clone(),
                    bundle::in_group(&apps, &suite.components),
                )
            })
            .collect()
    };
    fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let payload = Payload::new(&manifest, base, target);
    let sign = !args.flag("--no-sign");
    for (name, members) in groups {
        if members.is_empty() {
            return Err(format!("suite `{name}` has no app with a `macos` file"));
        }
        let image = out.join(format!(
            "{}-{}-{target}.dmg",
            folder_name(&name).replace(' ', "-"),
            manifest.package.version
        ));
        let stage = out.join(".kago-dmg");
        // removed on every exit, so a failed build leaves no staging folder.
        let _cleanup = Scratch(vec![stage.clone()]);
        let _ = fs::remove_dir_all(&stage);
        fs::create_dir_all(&stage).map_err(|e| format!("{}: {e}", stage.display()))?;
        for app in members {
            let exe = payload.locate(&app.exe_source)?;
            let icon = match &app.icon {
                Some((source, _)) => Some(payload.locate(source)?),
                None => None,
            };
            // an icon with no `.icns` beside it is Windows' alone.
            let mut app = app.clone();
            let mut documents: Vec<(PathBuf, String)> = Vec::new();
            for ty in &mut app.types {
                let Some((source, name)) = ty.icon.take() else {
                    continue;
                };
                if let Some(path) = payload.locate(&source).ok().filter(|p| p.is_file()) {
                    if !documents.iter().any(|(_, n)| *n == name) {
                        documents.push((path, name.clone()));
                    }
                    ty.icon = Some((source, name));
                }
            }
            let bundle = bundle::write_app(&app, &exe, icon.as_deref(), &documents, &stage)?;
            if sign {
                bundle::sign_adhoc(&bundle)?;
            }
            println!("  {}", bundle.display());
        }
        bundle::link_applications(&stage)?;
        let _ = fs::remove_file(&image);
        bundle::make_image(&stage, &name, &image)?;
        println!("{}", image.display());
    }
    Ok(ExitCode::SUCCESS)
}
