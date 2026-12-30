//! setup mode: this executable carries a package and was started to install
//! it. a window by default; `--silent` (or NSIS's `/S`) for no window and no
//! prompt, with `--components a,b` and `--location <dir>` for rollouts.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use kago::container::Container;
use kago::format::setup::{self, Embedded};
use kago::install::{InstallPlan, Operation, Scope};
use kago::manifest::SemanticPath;
use kago::platform;
use kago::transaction;

const SETUP_USAGE: &str = "\
usage: <setup>.exe [--silent | /S] [--components <a,b>] [--location <dir>]
                   [--scope user|machine] [--set <field>=<value>]...

  (nothing)           open the setup window
  --silent, /S        install without a window, with the defaults
  --components <a,b>  with --silent: these optional components, besides the
                      required ones; an empty list installs only those
  --location <dir>    with --silent: install into this folder
  --scope <s>         with --silent, for a package that lets you pick:
                      machine (for everyone, the default) or user
  --set <field>=<value>
                      with --silent: answer a field of the package's own
                      pages; the rest keep the installed version's answer,
                      else their default

exit code 0 when installed, 1 otherwise; errors go to stderr.
";

/// what the setup's own command line asked for.
#[derive(Debug, Default, PartialEq, Eq)]
struct SetupArgs {
    silent: bool,
    components: Option<Vec<String>>,
    location: Option<PathBuf>,
    scope: Option<Scope>,
    /// answers to the package's own fields, by id.
    answers: std::collections::BTreeMap<String, String>,
    /// a file of more answers, read once and deleted.
    answers_file: Option<PathBuf>,
    /// started by the setup window with administrator rights, to install
    /// for everyone what was picked there.
    elevated: bool,
    help: bool,
}

/// the setup's arguments, or `None` when they are not setup arguments, so
/// the executable runs as plain kago (the uninstall entry relies on that).
fn setup_args(args: &[String]) -> Option<Result<SetupArgs, String>> {
    let mut out = SetupArgs::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--silent" | "/S" | "/s" => out.silent = true,
            "--help" | "-h" | "/?" => out.help = true,
            "--components" => match it.next() {
                Some(list) => {
                    out.components = Some(
                        list.split(',')
                            .map(str::trim)
                            .filter(|c| !c.is_empty())
                            .map(str::to_owned)
                            .collect(),
                    );
                }
                None => return Some(Err("`--components` needs a list like a,b".to_owned())),
            },
            "--location" => match it.next() {
                Some(dir) => out.location = Some(PathBuf::from(dir)),
                None => return Some(Err("`--location` needs a folder".to_owned())),
            },
            "--scope" => match it.next().map(|s| s.parse()) {
                Some(Ok(scope)) => out.scope = Some(scope),
                Some(Err(e)) => return Some(Err(e)),
                None => return Some(Err("`--scope` needs user or machine".to_owned())),
            },
            "--set" => match it.next().and_then(|a| a.split_once('=')) {
                Some((id, value)) => {
                    out.answers.insert(id.to_owned(), value.to_owned());
                }
                None => return Some(Err("`--set` needs <field>=<value>".to_owned())),
            },
            "--elevated" => out.elevated = true,
            // answers the window that asked for administrator rights got.
            "--answers" => match it.next() {
                Some(file) => out.answers_file = Some(PathBuf::from(file)),
                None => return Some(Err("`--answers` needs a file".to_owned())),
            },
            _ => return None,
        }
    }
    let picked = out.components.is_some()
        || out.location.is_some()
        || out.scope.is_some()
        || !out.answers.is_empty();
    if !out.silent && !out.elevated && picked {
        return Some(Err(
            "`--components`, `--location`, `--scope` and `--set` go with `--silent`; the window asks for them"
                .to_owned(),
        ));
    }
    Some(Ok(out))
}

/// installs the embedded package when there is one and the arguments are
/// setup arguments. `None` means run as plain kago.
pub fn run_embedded() -> Option<ExitCode> {
    let exe = std::env::current_exe().ok()?;
    let embedded = setup::embedded(&exe).ok()??;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut parsed = match setup_args(&args)? {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("setup: {e}\n\n{SETUP_USAGE}");
            return Some(ExitCode::FAILURE);
        }
    };
    if let Err(e) = read_answers(&mut parsed) {
        eprintln!("setup: {e}");
        return Some(ExitCode::FAILURE);
    }
    if parsed.help {
        print!("{SETUP_USAGE}");
        return Some(ExitCode::SUCCESS);
    }
    let (plan, folder) = match Container::open(&exe, embedded.offset) {
        Ok(c) => (c.header.plan, c.header.setup.folder),
        Err(e) => {
            eprintln!("setup failed: {e}");
            return Some(ExitCode::FAILURE);
        }
    };
    if parsed.location.is_some() && folder == kago::manifest::FolderChoice::Fixed {
        eprintln!("setup: {} installs into a fixed folder", plan.name);
        return Some(ExitCode::FAILURE);
    }
    // whole before a restart with administrator rights, which starts in
    // System32.
    let location = match parsed.location.as_deref().map(std::path::absolute) {
        Some(Ok(dir)) => Some(dir),
        Some(Err(e)) => {
            eprintln!("setup failed: {e}");
            return Some(ExitCode::FAILURE);
        }
        None => None,
    };
    let scope = match starting_scope(&plan, parsed.scope) {
        Ok(scope) => scope,
        Err(e) => {
            eprintln!("setup: {e}");
            return Some(ExitCode::FAILURE);
        }
    };
    // for everyone goes to Program Files: ask for administrator rights
    // once, by starting this setup again with the UAC prompt. a window
    // that lets the person pick asks only once they picked everyone.
    let window = !parsed.silent && cfg!(feature = "gui");
    let asks_later = window && plan.scope_open && !parsed.elevated;
    if scope == Scope::Machine && !asks_later && !platform::is_elevated() {
        let mut again = args.clone();
        if let Some(dir) = &location
            && let Some(at) = again.iter().position(|a| a == "--location")
            && let Some(value) = again.get_mut(at + 1)
        {
            *value = dir.display().to_string();
        }
        if plan.scope_open && parsed.scope.is_none() {
            again.extend(["--scope".to_owned(), scope.to_string()]);
        }
        return Some(match platform::run_elevated(&exe, &again, true) {
            Ok(code) => u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from),
            Err(e) => {
                eprintln!("setup: {e}");
                ExitCode::FAILURE
            }
        });
    }
    // one setup per package at a time. the one started with administrator
    // rights waits a moment for the window that started it to close.
    let wait = if parsed.elevated { 10_000 } else { 0 };
    let Some(_instance) = platform::claim(plan.package.as_str(), wait) else {
        if window {
            #[cfg(feature = "gui")]
            {
                let (title, text) = kago::gui::setup::already_running(&plan.name);
                platform::tell(&title, &text);
            }
        }
        eprintln!("setup: {} is being installed or removed already", plan.name);
        return Some(ExitCode::FAILURE);
    };
    if window {
        #[cfg(feature = "gui")]
        return Some(self::window(exe, embedded, &plan, scope, &parsed));
    }
    let choice = Choice {
        components: parsed.components.as_deref(),
        location: location.as_deref(),
        scope,
        answers: &parsed.answers,
    };
    Some(match install(&exe, embedded, &choice, &mut |_, _| {}) {
        Ok(done) => {
            println!("installed {}", done.name);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("setup failed: {e}");
            ExitCode::FAILURE
        }
    })
}

/// the answers file the window that asked for administrator rights wrote,
/// read once and deleted.
fn read_answers(parsed: &mut SetupArgs) -> Result<(), String> {
    let Some(file) = parsed.answers_file.take() else {
        return Ok(());
    };
    let read = fs::read_to_string(&file);
    let _ = fs::remove_file(&file);
    let answers = read
        .map_err(|e| e.to_string())
        .and_then(|t| {
            serde_json::from_str::<std::collections::BTreeMap<String, String>>(&t)
                .map_err(|e| e.to_string())
        })
        .map_err(|e| format!("{}: {e}", file.display()))?;
    parsed.answers.extend(answers);
    Ok(())
}

/// where the install starts: the scope asked for, else the one it is
/// installed in, else for everyone when the person may pick.
fn starting_scope(plan: &InstallPlan, asked: Option<Scope>) -> Result<Scope, String> {
    if !plan.scope_open {
        return match asked {
            Some(asked) if asked != plan.scope => Err(format!(
                "{} installs for {} only",
                plan.name,
                everyone_or_user(plan.scope)
            )),
            _ => Ok(plan.scope),
        };
    }
    if let Some(asked) = asked {
        return Ok(asked);
    }
    let installed = platform::host().ok().and_then(|p| {
        [Scope::Machine, Scope::User].into_iter().find(|scope| {
            transaction::store(p.as_ref(), *scope)
                .ok()
                .and_then(|store| store.read_receipt(&plan.package).ok().flatten())
                .is_some()
        })
    });
    Ok(installed.unwrap_or(Scope::Machine))
}

fn everyone_or_user(scope: Scope) -> &'static str {
    match scope {
        Scope::Machine => "everyone",
        Scope::User => "the current user",
    }
}

/// what installing in `scope` would find: the installed version and its
/// folder, or the default folder.
#[cfg(feature = "gui")]
fn place(
    host: Option<&dyn platform::Platform>,
    plan: &InstallPlan,
    scope: Scope,
) -> (kago::gui::setup::Place, Option<PathBuf>) {
    use kago::gui::setup::{Existing, Place};
    use kago::manifest::Root;

    let receipt = host
        .and_then(|p| transaction::store(p, scope).ok())
        .and_then(|store| store.read_receipt(&plan.package).ok().flatten());
    let elsewhere = host.is_some_and(|p| other_install(p, scope, &plan.package).is_some());
    let existing = match &receipt {
        Some(r) => match r.version.cmp_precedence(&plan.version) {
            std::cmp::Ordering::Equal => Existing::Same,
            std::cmp::Ordering::Less => Existing::Older(r.version.to_string()),
            std::cmp::Ordering::Greater => Existing::Newer {
                version: r.version.to_string(),
                allowed: plan.downgrade == kago::manifest::Downgrade::Allow,
            },
        },
        None if elsewhere => Existing::Elsewhere {
            for_everyone: scope == Scope::User,
        },
        None => Existing::None,
    };
    let installed = receipt.and_then(|r| r.roots.get(&Root::App).cloned());
    let default = host
        .and_then(|p| p.roots(scope, &plan.name).ok())
        .and_then(|r| r.0.get(&Root::App).cloned());
    let place = Place {
        location: installed.clone().or(default),
        existing,
    };
    (place, installed)
}

#[cfg(feature = "gui")]
fn window(
    exe: PathBuf,
    embedded: Embedded,
    plan: &InstallPlan,
    scope: Scope,
    parsed: &SetupArgs,
) -> ExitCode {
    use kago::gui::setup::{Folder, Info, Installed, License, Picked, run};
    use kago::install::check_folder;
    use kago::manifest::FolderChoice;

    let (info, look, folder) = match Container::open(&exe, embedded.offset) {
        Ok(mut c) => {
            let brand = window_brand(&mut c);
            let host = platform::host().ok();
            let host = host.as_deref();
            let other_scope = match scope {
                Scope::Machine => Scope::User,
                Scope::User => Scope::Machine,
            };
            let (here, folder_now) = place(host, plan, scope);
            // an update or repair starts with what is installed ticked,
            // and the answers given then.
            let receipt = installed(host, plan, scope);
            let kept = receipt
                .as_ref()
                .map(|r| plan.kept_choices(&r.components, &r.offered));
            let earlier = receipt.map(|r| r.answers).unwrap_or_default();
            let (there, folder_other) = place(host, plan, other_scope);
            // the elevated setup installs for everyone only, and leaving a
            // copy for everyone needs the rights only that setup has.
            let open = plan.scope_open
                && !parsed.elevated
                && (platform::is_elevated() || installed(host, plan, Scope::Machine).is_none());
            let folder = (c.header.setup.folder == FolderChoice::Choose).then(|| {
                let installed = move |everyone: bool| {
                    if everyone == (scope == Scope::Machine) {
                        folder_now.clone()
                    } else {
                        folder_other.clone()
                    }
                };
                Folder {
                    browse: platform::pick_folder,
                    free: platform::free_space,
                    check: Box::new(move |dir: &Path, everyone| {
                        check_folder(dir, installed(everyone).as_deref())
                    }),
                }
            });
            let picked = parsed.elevated.then(|| handed(parsed, plan));
            let info = Info {
                name: plan.name.clone(),
                version: plan.version.to_string(),
                publisher: plan.publisher.clone(),
                description: c.header.setup.description.clone(),
                inputs: shown_pages(plan),
                answers: earlier,
                place: here,
                for_everyone: scope == Scope::Machine,
                other: open.then_some(there),
                picked,
                brand,
                license: c.header.setup.license.as_ref().map(|l| License {
                    text: l.text.clone(),
                    accept: l.accept,
                }),
                base_size: plan.payload_size() - plan.choices.iter().map(|c| c.size).sum::<u64>(),
                components: window_components(plan, kept.as_deref()),
            };
            (info, c.header.setup.look, folder)
        }
        Err(e) => {
            eprintln!("setup failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    // picking everyone in a window without administrator rights starts
    // this setup again with them, carrying what was picked.
    // whether or not the choice is shown: a copy for everyone needs it too.
    let elevate = (plan.scope_open && !platform::is_elevated()).then(|| handoff(exe.clone()));
    let fields = plan.clone();
    let lang = kago::gui::setup::Lang::detect();
    let work = move |reporter: &kago::gui::setup::Reporter, picked: Picked| {
        let mut report = |fraction, stage: Stage<'_>| {
            let step = window_step(&stage).map(|item| fields.masked(&picked.answers, item));
            reporter.report(fraction, step);
        };
        let choice = Choice {
            components: Some(&picked.components),
            answers: &picked.answers,
            location: picked.location.as_deref(),
            scope: if picked.for_everyone {
                Scope::Machine
            } else {
                Scope::User
            },
        };
        install(&exe, embedded, &choice, &mut report)
            .map(|done| Installed {
                launch: done.launch,
            })
            .map_err(|e| window_failure(lang, &e))
    };
    let running = running_check(plan.package.clone());
    match run(look, &info, folder, (elevate, Some(running)), work) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("cannot open the setup window: {e}");
            ExitCode::FAILURE
        }
    }
}

/// starts this setup again with administrator rights and what the person
/// picked, to install for everyone.
#[cfg(feature = "gui")]
fn handoff(exe: PathBuf) -> kago::gui::setup::Elevate {
    Box::new(move |picked: &kago::gui::setup::Picked| {
        let mut args = vec![
            "--elevated".to_owned(),
            "--scope".to_owned(),
            Scope::Machine.to_string(),
            "--components".to_owned(),
            picked.components.join(","),
        ];
        if let Some(dir) = &picked.location {
            args.extend(["--location".to_owned(), dir.display().to_string()]);
        }
        // answers may be secret, and any program can read another's
        // command line: they go in a file only this user can read, which
        // the elevated setup deletes once read.
        let mut written = None;
        if !picked.answers.is_empty() {
            let file = std::env::temp_dir().join(format!(
                "kago-answers-{}-{}.json",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos())
            ));
            let text = serde_json::to_string(&picked.answers)
                .map_err(|e| kago::platform::ElevationError::Failed(e.to_string()))?;
            fs::write(&file, text).map_err(|e| {
                kago::platform::ElevationError::Failed(format!("{}: {e}", file.display()))
            })?;
            args.extend(["--answers".to_owned(), file.display().to_string()]);
            written = Some(file);
        }
        let started = platform::run_elevated(&exe, &args, false).map(|_| ());
        // declined or failed: nobody reads it, so it must not stay behind.
        if started.is_err()
            && let Some(file) = written
        {
            let _ = fs::remove_file(file);
        }
        started
    })
}

/// what the window that asked for administrator rights picked, as its
/// arguments say.
#[cfg(feature = "gui")]
fn handed(parsed: &SetupArgs, plan: &InstallPlan) -> kago::gui::setup::Picked {
    kago::gui::setup::Picked {
        components: parsed.components.clone().unwrap_or_else(|| {
            plan.choices
                .iter()
                .filter(|c| c.default)
                .map(|c| c.id.clone())
                .collect()
        }),
        location: parsed.location.clone(),
        for_everyone: true,
        answers: parsed.answers.clone(),
    }
}

/// the receipt of `plan`'s package installed in `scope`, if it is.
#[cfg(feature = "gui")]
fn installed(
    host: Option<&dyn kago::platform::Platform>,
    plan: &InstallPlan,
    scope: Scope,
) -> Option<kago::receipt::Receipt> {
    let store = transaction::store(host?, scope).ok()?;
    store.read_receipt(&plan.package).ok().flatten()
}

/// the setup's brand with its images decoded. an image that does not
/// decode is left out rather than stopping the setup.
#[cfg(feature = "gui")]
fn window_brand(c: &mut Container) -> kago::gui::setup::Brand {
    let mut image = |name: &str| {
        c.asset(name)
            .ok()
            .flatten()
            .and_then(|png| kago::format::image::decode_png(&png).ok())
    };
    let (logo, header, side) = (image("logo"), image("header"), image("side"));
    let banner = image("banner");
    let brand = &c.header.setup.brand;
    kago::gui::setup::Brand {
        text: brand.text.clone(),
        accent: brand.accent,
        welcome: brand.welcome.clone(),
        finish: brand.finish.clone(),
        link: brand.link.clone(),
        logo,
        header,
        side,
        banner,
    }
}

/// the plan's choices as tick boxes, ticked as `kept` says for an update,
/// else as the package says. one for something this machine lacks starts
/// unticked, unless it cannot be left out.
#[cfg(feature = "gui")]
fn window_components(
    plan: &InstallPlan,
    kept: Option<&[String]>,
) -> Vec<kago::gui::setup::Component> {
    plan.choices
        .iter()
        .map(|choice| {
            let missing = choice
                .detect
                .as_ref()
                .filter(|d| !platform::satisfied(&d.check))
                .map(|d| d.name.clone());
            kago::gui::setup::Component {
                id: choice.id.clone(),
                name: choice.name.clone(),
                description: choice.description.clone(),
                default: choice.required
                    || kept.map_or(choice.default && missing.is_none(), |k| {
                        k.contains(&choice.id)
                    }),
                required: choice.required,
                depends: choice.depends.clone(),
                size: choice.size,
                missing,
            }
        })
        .collect()
}

/// ids of the pages whose `skip` check finds its thing: left out, their
/// fields keep their last answer or default.
pub(super) fn skipped_pages(plan: &InstallPlan) -> Vec<String> {
    plan.inputs
        .iter()
        .filter(|page| {
            page.skip
                .as_ref()
                .is_some_and(|skip| platform::satisfied(&skip.check))
        })
        .map(|page| page.id.clone())
        .collect()
}

/// the pages to show: one whose `skip` check finds its thing is left out.
#[cfg(feature = "gui")]
fn shown_pages(plan: &InstallPlan) -> Vec<kago::manifest::InputPage> {
    plan.inputs
        .iter()
        .filter(|page| {
            !page
                .skip
                .as_ref()
                .is_some_and(|skip| platform::satisfied(&skip.check))
        })
        .cloned()
        .collect()
}

/// a line for the details list.
#[cfg(feature = "gui")]
fn window_step(stage: &Stage<'_>) -> kago::gui::setup::Step {
    use kago::gui::setup::Step;
    match stage {
        Stage::Unpack(path) => Step::Unpack(path.to_string()),
        Stage::Prerequisite(name) => Step::Prerequisite((*name).to_owned()),
        Stage::Apply(op) => match op {
            Operation::CreateDirectory { path } => Step::Folder(path.to_string()),
            Operation::InstallFile { target, .. } => Step::File(target.to_string()),
            Operation::AddPathEntry { directory, .. } => Step::Path(directory.to_string()),
            Operation::Change { place, .. } => Step::Setting(place.to_string()),
            Operation::CreateShortcut { name, .. } => Step::Shortcut(name.clone()),
            Operation::RegisterApplication { display_name, .. } => {
                Step::Register(display_name.clone())
            }
            Operation::Run { command, .. } => Step::Hook(command.to_string()),
            Operation::InstallService { id, .. } => Step::Service(id.clone()),
            Operation::AllowThroughFirewall { name, .. } => Step::Firewall(name.clone()),
            Operation::InstallDriver { inf, .. } => Step::Driver(inf.to_string()),
            Operation::ExplorerMenu { title, .. } => Step::Explorer(title.clone()),
            Operation::TrustPublisher { certificate, .. } => Step::Trust(certificate.to_string()),
        },
    }
}

struct Done {
    name: String,
    /// offered by the window as "Open".
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    launch: Option<PathBuf>,
}

/// what the install is at, for a progress display.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
enum Stage<'a> {
    Unpack(&'a SemanticPath),
    /// another vendor's installer, by its name.
    Prerequisite(&'a str),
    Apply(&'a Operation),
}

/// the programs using what `package` installed, for the window to ask
/// before closing them.
#[cfg(feature = "gui")]
fn running_check(package: kago::package::PackageId) -> kago::gui::setup::Running {
    Box::new(move || {
        platform::host()
            .ok()
            .map(|p| installed_files(p.as_ref(), &package))
            .and_then(|files| platform::programs_using(&files).ok())
            .unwrap_or_default()
    })
}

/// the plan with what the person picked, after checking the picks, the
/// folder and that the drives have room.
fn chosen(
    plan: &InstallPlan,
    choice: &Choice<'_>,
    store: &transaction::Store,
    platform: &dyn kago::platform::Platform,
    staging: &Path,
) -> Result<InstallPlan, Failure> {
    if let Some(chosen) = choice.components
        && let Some(unknown) = chosen
            .iter()
            .find(|c| !plan.choices.iter().any(|choice| &choice.id == *c))
    {
        let known: Vec<&str> = plan.choices.iter().map(|c| c.id.as_str()).collect();
        return Err(Failure::Text(format!(
            "unknown component `{unknown}`; this setup has {}",
            if known.is_empty() {
                "none".to_owned()
            } else {
                known.join(", ")
            }
        )));
    }
    if let Some(dir) = choice.location {
        let installed = store
            .read_receipt(&plan.package)
            .ok()
            .flatten()
            .and_then(|r| r.roots.get(&kago::manifest::Root::App).cloned());
        kago::install::check_folder(dir, installed.as_deref()).map_err(|e| Failure::Folder {
            why: format!("{}: {e}", dir.display()),
        })?;
    }
    // an update or repair keeps what is installed.
    let previous = store.read_receipt(&plan.package).ok().flatten();
    let plan = match (choice.components, &previous) {
        (Some(chosen), _) => plan.select(chosen.iter().map(String::as_str)),
        (None, Some(r)) => {
            let kept = plan.kept_choices(&r.components, &r.offered);
            plan.select(kept.iter().map(String::as_str))
        }
        (None, None) => plan.with_defaults(),
    };
    let plan = plan
        .answered(
            choice.answers,
            previous.as_ref().map(|r| &r.answers),
            &skipped_pages(&plan),
        )
        .map_err(|why| Failure::Answers { why })?;
    let app = choice
        .location
        .map(Path::to_path_buf)
        .or_else(|| previous.and_then(|r| r.roots.get(&kago::manifest::Root::App).cloned()))
        .or_else(|| {
            let roots = platform.roots(plan.scope, &plan.name).ok()?;
            roots.0.get(&kago::manifest::Root::App).cloned()
        });
    if let Some(app) = app {
        check_space(plan.payload_size(), staging, &app).map_err(|why| Failure::Space { why })?;
    }
    Ok(plan)
}

/// installs each prerequisite whose check fails, from the setup's own
/// copy, with the UAC prompt when it needs administrator rights and this
/// setup has none. `started` hears each one's name.
fn run_prerequisites(
    container: &mut Container,
    plan: &InstallPlan,
    staging: &Path,
    started: &mut dyn FnMut(&str),
) -> Result<(), String> {
    for p in &plan.prerequisites {
        if platform::satisfied(&p.check) {
            continue;
        }
        started(&p.name);
        let bytes = container
            .asset(&p.asset())
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("this setup lacks its copy of {}", p.name))?;
        let dir = staging.join("prerequisites").join(&p.id);
        let file = dir.join(&p.file_name);
        fs::create_dir_all(&dir)
            .and_then(|()| fs::write(&file, bytes))
            .map_err(|e| format!("{}: {e}", file.display()))?;
        // an .msi goes through Windows Installer.
        let msi = Path::new(&p.file_name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("msi"));
        let (program, mut arguments) = if msi {
            (
                PathBuf::from("msiexec"),
                vec!["/i".to_owned(), file.display().to_string()],
            )
        } else {
            (file.clone(), Vec::new())
        };
        arguments.extend(p.arguments.iter().cloned());
        let code = if p.admin && !platform::is_elevated() {
            platform::run_elevated(&program, &arguments, true).map_err(|e| e.to_string())?
        } else {
            let status = std::process::Command::new(&program)
                .args(&arguments)
                .status()
                .map_err(|e| format!("cannot run {}: {e}", program.display()))?;
            status.code().map_or(1, i32::cast_unsigned)
        };
        // 3010 and 1641: done, restart later; 1638: a newer one is there.
        if !matches!(code, 0 | 3010 | 1641 | 1638) {
            return Err(format!("{} did not install (exit code {code})", p.name));
        }
        if !platform::satisfied(&p.check) {
            return Err(format!(
                "{} said it installed, but it still cannot be found",
                p.name
            ));
        }
    }
    Ok(())
}

/// refuses when a drive lacks room. the payload is unpacked into
/// `staging`, then copied to `app`, so both hold it for a moment.
fn check_space(needed: u64, staging: &Path, app: &Path) -> Result<(), String> {
    /// the runtime, the receipt and the journal.
    const SLACK: u64 = 16 << 20;
    let drive = |p: &Path| {
        p.components()
            .next()
            .map(|c| c.as_os_str().to_ascii_uppercase())
    };
    let mut wants = vec![(staging, needed + SLACK)];
    if drive(staging) == drive(app) {
        wants[0].1 += needed;
    } else {
        wants.push((app, needed + SLACK));
    }
    for (path, want) in wants {
        if let Some(free) = platform::free_space(path)
            && free < want
        {
            return Err(format!(
                "not enough space on the drive of {}: {} needed, {} free",
                path.display(),
                megabytes(want),
                megabytes(free)
            ));
        }
    }
    Ok(())
}

fn megabytes(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss, reason = "shown rounded")]
    let mb = bytes as f64 / 1_000_000.0;
    format!("{mb:.1} MB")
}

/// every file the package has installed, for everyone or just this user.
fn installed_files(
    platform: &dyn kago::platform::Platform,
    package: &kago::package::PackageId,
) -> Vec<PathBuf> {
    [Scope::User, Scope::Machine]
        .into_iter()
        .filter_map(|scope| transaction::store(platform, scope).ok())
        .filter_map(|store| store.read_receipt(package).ok().flatten())
        .flat_map(|receipt| receipt.files())
        .collect()
}

/// the same package installed in the other scope, with that scope's store.
fn other_install(
    platform: &dyn kago::platform::Platform,
    scope: Scope,
    package: &kago::package::PackageId,
) -> Option<(Scope, transaction::Store)> {
    let other = match scope {
        Scope::User => Scope::Machine,
        Scope::Machine => Scope::User,
    };
    let store = transaction::store(platform, other).ok()?;
    store
        .read_receipt(package)
        .ok()
        .flatten()
        .map(|_| (other, store))
}

/// removes the copy installed the other way, now this one is in. whether
/// it took back settings, which both may have set and it alone owned: the
/// new install then sets them again and owns them.
fn remove_other(
    platform: &dyn kago::platform::Platform,
    plan: &InstallPlan,
    other: &transaction::Store,
) -> Result<bool, Failure> {
    let old = other.read_receipt(&plan.package).ok().flatten();
    let left = |why: String| Failure::LeftBehind {
        name: plan.name.clone(),
        why,
    };
    let done =
        transaction::remove(&plan.package, platform, other).map_err(|e| left(e.to_string()))?;
    if let Some(failed) = done.failed.first() {
        return Err(left(failed.clone()));
    }
    Ok(old.is_some_and(|r| {
        r.resources
            .iter()
            .any(|r| matches!(r, kago::receipt::Resource::Changed { .. }))
    }))
}

/// why an install stopped. the silent setup prints it in English; the
/// window translates it with [`window_failure`].
#[derive(Debug)]
enum Failure {
    Install(transaction::Error),
    Close { name: String, why: String },
    OnlyEveryone { name: String },
    NeedsAdmin,
    LeftBehind { name: String, why: String },
    Unpack { why: String },
    Prerequisite { why: String },
    Answers { why: String },
    Space { why: String },
    Folder { why: String },
    Text(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Install(e) => write!(f, "{e}"),
            Self::Close { name, why } => {
                write!(f, "cannot close the programs using {name}: {why}")
            }
            Self::NeedsAdmin => f.write_str("installing for everyone needs administrator rights"),
            Self::OnlyEveryone { name } => write!(
                f,
                "{name} is installed for everyone; removing that needs administrator rights. install it for everyone, or uninstall it first"
            ),
            Self::LeftBehind { name, why } => write!(
                f,
                "{name} is installed, but the other copy could not be removed: {why}"
            ),
            Self::Unpack { why } => write!(f, "cannot unpack: {why}"),
            Self::Prerequisite { why }
            | Self::Answers { why }
            | Self::Space { why }
            | Self::Folder { why } => f.write_str(why),
            Self::Text(text) => f.write_str(text),
        }
    }
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

/// the window's words for `failure`, in the language the person uses.
#[cfg(feature = "gui")]
fn window_failure(lang: kago::gui::setup::Lang, failure: &Failure) -> String {
    use kago::gui::setup::Line;
    use kago::transaction::Error;

    match failure {
        Failure::Install(error) => match error {
            Error::Locked(_) => lang.line(Line::ErrLocked).to_owned(),
            Error::Downgrade { installed, offered } => lang.fill(
                Line::ErrDowngrade,
                &[("installed", installed), ("offered", offered)],
            ),
            Error::Unmet(needs) => lang.fill(Line::ErrUnmet, &[("item", &needs.join(", "))]),
            Error::RolledBack(why) => lang.fill(Line::ErrRolledBack, &[("item", why)]),
            Error::Kept(why) => lang.fill(Line::ErrKept, &[("item", why)]),
            other => other.to_string(),
        },
        Failure::Close { name, why } => lang.fill(Line::ErrClose, &[("name", name), ("item", why)]),
        Failure::OnlyEveryone { name } => lang.fill(Line::ErrOnlyEveryone, &[("name", name)]),
        Failure::NeedsAdmin => lang.line(Line::ErrNeedsAdmin).to_owned(),
        Failure::LeftBehind { name, why } => {
            lang.fill(Line::ErrLeftBehind, &[("name", name), ("item", why)])
        }
        Failure::Unpack { why } => lang.fill(Line::ErrUnpack, &[("item", why)]),
        Failure::Prerequisite { why } => lang.fill(Line::ErrPrerequisite, &[("item", why)]),
        Failure::Answers { why } => lang.fill(Line::ErrAnswers, &[("item", why)]),
        Failure::Space { why } => lang.fill(Line::ErrSpace, &[("item", why)]),
        Failure::Folder { why } => lang.fill(Line::ErrFolder, &[("item", why)]),
        Failure::Text(text) => text.clone(),
    }
}

/// what the person installing picked.
struct Choice<'a> {
    /// optional components to install, the defaults when `None`.
    components: Option<&'a [String]>,
    /// `{app}` when not the default or the installed version's folder.
    location: Option<&'a Path>,
    /// for everyone or just this user.
    scope: Scope,
    /// answers to the package's own fields; the rest keep what the
    /// installed version had, else their defaults.
    answers: &'a std::collections::BTreeMap<String, String>,
}

/// installs the embedded package as `choice` says. `progress` hears each
/// step with how far along the whole install is, 0 to 1: unpacking each
/// file, then each operation.
fn install(
    exe: &Path,
    embedded: Embedded,
    choice: &Choice<'_>,
    progress: &mut dyn FnMut(f32, Stage<'_>),
) -> Result<Done, Failure> {
    let mut container = Container::open(exe, embedded.offset).map_err(|e| e.to_string())?;
    let plan = container
        .header
        .plan
        .in_scope(choice.scope)
        .ok_or_else(|| {
            let plan = &container.header.plan;
            format!(
                "{} installs for {} only",
                plan.name,
                everyone_or_user(plan.scope)
            )
        })?;
    // the state for everyone is read-only without the rights: say that, not
    // "access denied".
    if plan.scope == Scope::Machine && !platform::is_elevated() {
        return Err(Failure::NeedsAdmin);
    }
    let platform = platform::host()?;
    let store = transaction::store(platform.as_ref(), plan.scope).map_err(|e| e.to_string())?;
    // the copy for everyone goes first, which takes administrator rights:
    // say so before anything is closed or run.
    if let Some((Scope::Machine, _)) = other_install(platform.as_ref(), plan.scope, &plan.package)
        && !platform::is_elevated()
    {
        return Err(Failure::OnlyEveryone {
            name: plan.name.clone(),
        });
    }
    let staging = store.root().join("staging").join(plan.package.as_str());
    let _ = fs::remove_dir_all(&staging);
    let result = (|| -> Result<Done, Failure> {
        // choose first: what is not installed is not unpacked either.
        let plan = chosen(&plan, choice, &store, platform.as_ref(), &staging)?;
        let operations = plan.operations.len();
        #[allow(clippy::cast_precision_loss)]
        let share = |done: usize, total: usize| done as f32 / total.max(1) as f32;
        let mut files = 0;
        let plan = container
            .extract_plan(plan, &staging.join("payload"), &mut |i, n, target| {
                files = n;
                progress(share(i, n + operations), Stage::Unpack(target));
            })
            .map_err(|e| Failure::Unpack { why: e.to_string() })?;
        let plan = match choice.location {
            Some(dir) => plan.at(dir),
            None => plan,
        };
        let runtime = staging.join(format!("kago{}", std::env::consts::EXE_SUFFIX));
        // a signed setup carries its runtime signed, ready to use as is.
        match container.asset(setup::RUNTIME_ASSET) {
            Ok(Some(signed)) => fs::write(&runtime, signed),
            _ => setup::extract_stub(exe, embedded, &runtime),
        }
        .map_err(|e| e.to_string())?;
        if let Ok(Some(signed)) = container.asset(setup::UNINSTALLER_ASSET) {
            let uninstaller = runtime.with_file_name(transaction::UNINSTALLER);
            fs::write(&uninstaller, signed).map_err(|e| e.to_string())?;
        }
        // the installed app, or anything else using its files, is closed:
        // the window asked first; a silent install closes it like Inno's
        // CloseApplications.
        platform::close_programs(&installed_files(platform.as_ref(), &plan.package)).map_err(
            |why| Failure::Close {
                name: plan.name.clone(),
                why,
            },
        )?;
        let before = share(files, files + operations);
        run_prerequisites(&mut container, &plan, &staging, &mut |name| {
            progress(before, Stage::Prerequisite(name));
        })
        .map_err(|why| Failure::Prerequisite { why })?;
        // the same package installed the other way may say no; it goes once
        // this one is in, so a failed install leaves it as it was.
        let other = other_install(platform.as_ref(), plan.scope, &plan.package);
        if let Some((_, other)) = &other {
            transaction::ask(&plan.package, other).map_err(Failure::Install)?;
        }
        let mut receipt = transaction::install_observed(
            &plan,
            platform.as_ref(),
            &store,
            &runtime,
            &mut |i, n, op| progress(share(files + i, files + n), Stage::Apply(op)),
        )
        .map_err(Failure::Install)?;
        if let Some((_, other)) = other {
            let shared = remove_other(platform.as_ref(), &plan, &other)?;
            if shared {
                receipt = transaction::install(&plan, platform.as_ref(), &store, &runtime)
                    .map_err(Failure::Install)?;
            }
        }
        let launch = plan.operations.iter().find_map(|op| match op {
            Operation::RegisterApplication {
                entrypoint: Some(e),
                ..
            } => receipt.absolute(e),
            _ => None,
        });
        Ok(Done {
            name: plan.name.clone(),
            launch,
        })
    })();
    let _ = fs::remove_dir_all(&staging);
    if let Some(parent) = staging.parent() {
        // only when no other setup is staging.
        let _ = fs::remove_dir(parent);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Option<Result<SetupArgs, String>> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        setup_args(&args)
    }

    #[test]
    fn setup_arguments() {
        assert_eq!(parse(&[]), Some(Ok(SetupArgs::default())));
        let silent = parse(&[
            "/S",
            "--components",
            "steamvr, desktop",
            "--location",
            "D:/Apps/X",
        ])
        .unwrap()
        .unwrap();
        assert!(silent.silent);
        assert_eq!(silent.components.unwrap(), ["steamvr", "desktop"]);
        assert_eq!(silent.location, Some(PathBuf::from("D:/Apps/X")));
        assert!(
            parse(&["--location", "D:/x"]).unwrap().is_err(),
            "the window asks itself"
        );
        assert!(parse(&["--components"]).unwrap().is_err());
        let picked = parse(&["/S", "--scope", "user"]).unwrap().unwrap();
        assert_eq!(picked.scope, Some(Scope::User));
        assert!(parse(&["/S", "--scope", "all"]).unwrap().is_err());
        assert!(
            parse(&["--scope", "user"]).unwrap().is_err(),
            "the window asks"
        );
        let handed = parse(&["--elevated", "--scope", "machine", "--components", ""])
            .unwrap()
            .unwrap();
        assert!(handed.elevated && !handed.silent);
        assert_eq!(handed.components, Some(Vec::new()));
        // anything else is plain kago, like the uninstall entry's call.
        assert_eq!(parse(&["uninstall", "dev.x.y"]), None);
    }
}
